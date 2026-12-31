//! Проверка обновлений на GitHub и загрузка файла релиза.
//!
//! HTTP — через WinHTTP (без сторонних крейтов): GET последнего релиза,
//! сравнение версий и скачивание ассета для Windows в папку «Загрузки».

use std::ffi::c_void;
use std::io::Read;
use std::mem::size_of;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use serde::Deserialize;
use windows::Win32::Foundation::GetLastError;
use windows::Win32::Networking::WinHttp::{
    INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_CONNECT_TIMEOUT,
    WINHTTP_OPTION_RECEIVE_TIMEOUT, WINHTTP_OPTION_SEND_TIMEOUT, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption,
};
use windows::core::PCWSTR;

use crate::i18n::{self, Language, tr};

const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const LATEST_RELEASE_URL: &str = "https://api.github.com/repos/semetriya/ram-pilot/releases/latest";
/// `WINHTTP_HEADER_NAME_BY_INDEX` из winhttp.h (это `NULL`).
const HEADER_NAME_BY_INDEX: PCWSTR = PCWSTR::null();
/// Не показывать окно консоли у `tar.exe` / `powershell.exe`.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const REPO_URL: &str = "https://github.com/semetriya/ram-pilot";

/// События фоновой проверки, загрузки и подготовки обновления.
#[derive(Debug)]
pub enum UpdateEvent {
    NoUpdates,
    Downloading {
        version: String,
        total: Option<u64>,
    },
    Progress {
        downloaded: u64,
    },
    Installing {
        version: String,
    },
    /// Новый exe распакован во временную папку — можно заменять текущий.
    Ready {
        version: String,
        exe: PathBuf,
    },
    Failed {
        title: String,
        detail: String,
    },
}

#[derive(Clone, Debug)]
pub struct UpdateInfo {
    pub version: String,
    pub asset_name: String,
    pub download_url: String,
    pub size: Option<u64>,
}

#[derive(Deserialize)]
struct Release {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

#[derive(Deserialize)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
    size: Option<u64>,
}

/// Запустить проверку обновлений в фоне. События приходят в канал.
pub fn spawn_update(ctx: eframe::egui::Context) -> Receiver<UpdateEvent> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("ram-pilot-update".to_owned())
        .spawn(move || run_update(&tx, &ctx));
    drop(spawned);
    rx
}

fn run_update(tx: &Sender<UpdateEvent>, ctx: &eframe::egui::Context) {
    let send = |event: UpdateEvent| {
        let _ = tx.send(event);
        ctx.request_repaint();
    };

    let info = match check_latest() {
        Ok(Some(info)) => info,
        Ok(None) => return send(UpdateEvent::NoUpdates),
        Err(detail) => {
            return send(UpdateEvent::Failed {
                title: tr(
                    "Не удалось проверить обновления",
                    "Could not check for updates",
                )
                .to_owned(),
                detail,
            });
        }
    };

    send(UpdateEvent::Downloading {
        version: info.version.clone(),
        total: info.size,
    });

    let work = update_dir();
    let _ = std::fs::remove_dir_all(&work);
    let archive = work.join(safe_file_name(&info.asset_name));
    let mut last_report = Instant::now();
    let result = download(&info.download_url, &archive, &mut |downloaded| {
        if last_report.elapsed() >= Duration::from_millis(120) {
            last_report = Instant::now();
            send(UpdateEvent::Progress { downloaded });
        }
    });
    if let Err(detail) = result {
        return send(UpdateEvent::Failed {
            title: tr(
                "Не удалось скачать обновление",
                "Could not download the update",
            )
            .to_owned(),
            detail,
        });
    }
    if let Some(expected) = info.size {
        let actual = std::fs::metadata(&archive).map(|meta| meta.len()).ok();
        if actual != Some(expected) {
            let actual = actual.unwrap_or(0);
            let detail = match i18n::current() {
                Language::Ru => format!(
                    "Размер скачанного файла не совпадает с ожидаемым: {actual} из {expected} байт."
                ),
                Language::En => format!(
                    "The downloaded file size does not match: {actual} of {expected} bytes."
                ),
            };
            return send(UpdateEvent::Failed {
                title: tr(
                    "Не удалось скачать обновление",
                    "Could not download the update",
                )
                .to_owned(),
                detail,
            });
        }
    }

    send(UpdateEvent::Installing {
        version: info.version.clone(),
    });
    match prepare_update(&archive, &info.asset_name, &work) {
        Ok(exe) => send(UpdateEvent::Ready {
            version: info.version,
            exe,
        }),
        Err(detail) => send(UpdateEvent::Failed {
            title: tr(
                "Не удалось установить обновление",
                "Could not install the update",
            )
            .to_owned(),
            detail,
        }),
    }
}

/// Временная папка, куда скачивается и распаковывается обновление.
pub fn update_dir() -> PathBuf {
    std::env::temp_dir().join("ram-pilot-update")
}

/// Куда переименовывается работающий exe на время замены: `ram-pilot.exe.old`.
pub fn old_exe_path(current: &Path) -> PathBuf {
    let name = current
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "ram-pilot.exe".to_owned());
    current.with_file_name(format!("{name}.old"))
}

/// Заменить текущий exe новой версией и запустить её. Возвращает путь запущенной программы.
/// Если что-то не вышло до запуска — старый exe возвращается на место.
pub fn install_update(new_exe: &Path) -> Result<PathBuf, String> {
    let current = std::env::current_exe().map_err(|err| {
        format!(
            "{} {err}.",
            tr(
                "Не удалось определить путь к программе:",
                "Could not determine the program path:"
            )
        )
    })?;
    let old = old_exe_path(&current);
    let _ = std::fs::remove_file(&old);
    // Запущенный exe можно переименовать, но не перезаписать — поэтому через `.old`.
    std::fs::rename(&current, &old).map_err(|err| {
        format!(
            "{} {err}.",
            tr(
                "Не удалось подготовить замену файла программы:",
                "Could not prepare the program file replacement:"
            )
        )
    })?;
    if let Err(err) = std::fs::copy(new_exe, &current) {
        let _ = std::fs::rename(&old, &current);
        return Err(format!(
            "{} {err}.",
            tr(
                "Не удалось записать новую версию программы:",
                "Could not write the new program version:"
            )
        ));
    }
    match Command::new(&current).spawn() {
        Ok(_) => {
            let _ = std::fs::remove_dir_all(update_dir());
            Ok(current)
        }
        Err(err) => {
            // Новая версия не запустилась — возвращаем старую.
            let _ = std::fs::remove_file(&current);
            let _ = std::fs::rename(&old, &current);
            Err(format!(
                "{} {err}.",
                tr(
                    "Не удалось запустить новую версию:",
                    "Could not launch the new version:"
                )
            ))
        }
    }
}

/// Убрать за собой после обновления: старый exe и временную папку загрузки.
pub fn cleanup_leftovers() {
    if let Ok(current) = std::env::current_exe() {
        let _ = std::fs::remove_file(old_exe_path(&current));
    }
    let _ = std::fs::remove_dir_all(update_dir());
}

/// Достать из скачанного файла новый `ram-pilot.exe`: zip распаковываем,
/// готовый exe проверяем хотя бы по заголовку `MZ`.
pub fn prepare_update(
    archive: &Path,
    asset_name: &str,
    work_dir: &Path,
) -> Result<PathBuf, String> {
    if !asset_name.to_ascii_lowercase().ends_with(".zip") {
        verify_pe(archive)?;
        return Ok(archive.to_path_buf());
    }
    let extract = work_dir.join("extract");
    let _ = std::fs::remove_dir_all(&extract);
    std::fs::create_dir_all(&extract).map_err(|err| {
        format!(
            "{} {err}.",
            tr(
                "Не удалось подготовить папку для распаковки:",
                "Could not prepare the extraction folder:"
            )
        )
    })?;
    extract_zip(archive, &extract)?;
    let exe = find_update_exe(&extract).ok_or_else(|| {
        tr(
            "В архиве обновления нет ram-pilot.exe.",
            "The update archive does not contain ram-pilot.exe.",
        )
        .to_owned()
    })?;
    verify_pe(&exe)?;
    Ok(exe)
}

fn extract_zip(archive: &Path, dest: &Path) -> Result<(), String> {
    // tar.exe (bsdtar) есть в Windows 10 1803+ и понимает zip.
    let tar = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .map(|root| root.join("System32").join("tar.exe"));
    if let Some(tar) = tar.filter(|path| path.is_file()) {
        let status = Command::new(tar)
            .arg("-xf")
            .arg(archive)
            .arg("-C")
            .arg(dest)
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        if let Ok(status) = status {
            if status.success() {
                return Ok(());
            }
        }
    }

    // Запасной вариант — PowerShell.
    let script = format!(
        "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
        ps_quote(&archive.display().to_string()),
        ps_quote(&dest.display().to_string()),
    );
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &script,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|err| {
            format!(
                "{} {err}.",
                tr(
                    "Не удалось запустить распаковку архива:",
                    "Could not start archive extraction:"
                )
            )
        })?;
    if output.status.success() {
        Ok(())
    } else {
        Err(tr(
            "Не удалось распаковать архив обновления.",
            "Could not extract the update archive.",
        )
        .to_owned())
    }
}

fn ps_quote(value: &str) -> String {
    value.replace('\'', "''")
}

/// Найти в распакованной папке именно `ram-pilot.exe`. Чужие exe из архива
/// (установщик, хелпер) не берём, даже если своего exe в архиве нет.
fn find_update_exe(dir: &Path) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name == "ram-pilot.exe" {
                return Some(path);
            }
        }
    }
    None
}

fn verify_pe(path: &Path) -> Result<(), String> {
    let meta = std::fs::metadata(path).map_err(|_| {
        tr(
            "Скачанный файл обновления не найден.",
            "The downloaded update file was not found.",
        )
        .to_owned()
    })?;
    if meta.len() < 64 * 1024 {
        return Err(tr(
            "Скачанный файл обновления слишком маленький.",
            "The downloaded update file is too small.",
        )
        .to_owned());
    }
    let mut file = std::fs::File::open(path).map_err(|err| {
        format!(
            "{} {err}.",
            tr(
                "Не удалось открыть файл обновления:",
                "Could not open the update file:"
            )
        )
    })?;
    let mut magic = [0u8; 2];
    file.read_exact(&mut magic).map_err(|err| {
        format!(
            "{} {err}.",
            tr(
                "Не удалось прочитать файл обновления:",
                "Could not read the update file:"
            )
        )
    })?;
    if &magic != b"MZ" {
        return Err(tr(
            "Скачанный файл не похож на программу Windows.",
            "The downloaded file does not look like a Windows program.",
        )
        .to_owned());
    }
    Ok(())
}

/// Последний релиз на GitHub. `Ok(None)` — обновляться некуда (или релизов нет).
pub fn check_latest() -> Result<Option<UpdateInfo>, String> {
    let response = http_get(
        LATEST_RELEASE_URL,
        "Accept: application/vnd.github+json\r\n",
        &mut |_| {},
    )?;
    if response.status == 404 {
        return Ok(None);
    }
    if response.status != 200 {
        return Err(format!(
            "{} {}.",
            tr("GitHub ответил кодом", "GitHub responded with code"),
            response.status
        ));
    }
    let release: Release = serde_json::from_slice(&response.body).map_err(|_| {
        tr(
            "Не удалось разобрать ответ GitHub.",
            "Could not parse the GitHub response.",
        )
        .to_owned()
    })?;
    let version = release
        .tag_name
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_owned();
    if version.is_empty() || !is_newer(&version, CURRENT_VERSION) {
        return Ok(None);
    }
    let Some(asset) = release
        .assets
        .iter()
        .filter_map(|asset| windows_asset_rank(&asset.name).map(|rank| (rank, asset)))
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, asset)| asset)
    else {
        return Err(match i18n::current() {
            Language::Ru => format!("В релизе v{version} нет файла для Windows."),
            Language::En => format!("Release v{version} has no Windows file."),
        });
    };
    Ok(Some(UpdateInfo {
        version,
        asset_name: asset.name.clone(),
        download_url: asset.browser_download_url.clone(),
        size: asset.size,
    }))
}

/// Насколько файл релиза подходит для автообновления (меньше — лучше).
/// Берём портативный zip под x64; установщик, arm64 и прочие exe пропускаем.
fn windows_asset_rank(name: &str) -> Option<(u8, u8)> {
    let lower = name.to_ascii_lowercase();
    let archive = lower.ends_with(".zip");
    let exe = lower.ends_with(".exe");
    if !archive && !exe {
        return None;
    }
    if !(lower.contains("windows") || lower.contains("win64") || lower.contains("x64")) {
        return None;
    }
    if lower.contains("setup") || lower.contains("installer") || lower.contains("arm64") {
        return None;
    }
    Some((
        if archive { 0 } else { 1 },
        if lower.contains("x64") { 0 } else { 1 },
    ))
}

/// Номера версий: `0.10.0` новее `0.9.9`; суффиксы вроде `-beta` отбрасываем.
pub fn is_newer(remote: &str, current: &str) -> bool {
    let remote = version_parts(remote);
    let current = version_parts(current);
    for index in 0..remote.len().max(current.len()) {
        let (a, b) = (
            remote.get(index).copied().unwrap_or(0),
            current.get(index).copied().unwrap_or(0),
        );
        if a != b {
            return a > b;
        }
    }
    false
}

fn version_parts(version: &str) -> Vec<u64> {
    version
        .trim()
        .trim_start_matches(['v', 'V'])
        .split(['.', '-', '+'])
        .take(3)
        .map(|part| part.parse::<u64>().unwrap_or(0))
        .collect()
}

/// Оставить от имени файла из сети только безопасные символы.
pub fn safe_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("").trim();
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned.chars().all(|c| c == '.') {
        "ram-pilot-update.zip".to_owned()
    } else {
        cleaned
    }
}

/// Скачать файл по HTTPS-ссылке. `progress` получает, сколько байт уже скачано.
pub fn download(url: &str, dest: &Path, progress: &mut dyn FnMut(u64)) -> Result<(), String> {
    let mut downloaded = 0u64;
    let response = http_get(url, "Accept: application/octet-stream\r\n", &mut |chunk| {
        downloaded += chunk;
        progress(downloaded);
    })?;
    if response.status != 200 {
        return Err(format!(
            "{} {}.",
            tr(
                "Сервер отдал файл с кодом",
                "The server returned the file with code"
            ),
            response.status
        ));
    }
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).map_err(|err| {
            format!(
                "{} {err}.",
                tr(
                    "Не удалось создать папку для загрузки:",
                    "Could not create the download folder:"
                )
            )
        })?;
    }
    std::fs::write(dest, &response.body).map_err(|err| {
        format!(
            "{} {err}.",
            tr(
                "Не удалось сохранить файл обновления:",
                "Could not save the update file:"
            )
        )
    })?;
    Ok(())
}

// ── WinHTTP ────────────────────────────────────────────────────────────

struct Internet(*mut c_void);

impl Drop for Internet {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

struct Response {
    status: u32,
    body: Vec<u8>,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_error(what: &str) -> String {
    let code = unsafe { GetLastError() }.0;
    let note = match i18n::current() {
        Language::Ru => format!("код WinHTTP {code}"),
        Language::En => format!("WinHTTP code {code}"),
    };
    format!("{what} ({note}).")
}

/// Делит `https://host/path` на хост и путь. Другие схемы не поддерживаем.
fn split_https(url: &str) -> Result<(String, String), String> {
    let rest = url.strip_prefix("https://").ok_or_else(|| {
        tr(
            "Ссылка должна начинаться с https://.",
            "The URL must start with https://.",
        )
        .to_owned()
    })?;
    let (host, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if host.is_empty() {
        return Err(tr(
            "В ссылке нет адреса сервера.",
            "The URL has no server address.",
        )
        .to_owned());
    }
    Ok((host.to_owned(), path.to_owned()))
}

fn open_session() -> Result<Internet, String> {
    let agent = wide(concat!("RAM Pilot/", env!("CARGO_PKG_VERSION")));
    let mut session = unsafe {
        WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    };
    if session.is_null() {
        // На старых сборках Windows автоматический прокси недоступен.
        session = unsafe {
            WinHttpOpen(
                PCWSTR(agent.as_ptr()),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        };
    }
    if session.is_null() {
        return Err(last_error(tr(
            "Не удалось запустить WinHTTP",
            "Could not start WinHTTP",
        )));
    }
    let session = Internet(session);
    for (option, millis) in [
        (WINHTTP_OPTION_CONNECT_TIMEOUT, 10_000u32),
        (WINHTTP_OPTION_SEND_TIMEOUT, 15_000),
        (WINHTTP_OPTION_RECEIVE_TIMEOUT, 20_000),
    ] {
        let bytes = millis.to_le_bytes();
        unsafe {
            let _ = WinHttpSetOption(Some(session.0 as *const c_void), option, Some(&bytes));
        }
    }
    Ok(session)
}

/// GET по HTTPS с ручным сопровождением до 5 перенаправлений.
fn http_get(
    url: &str,
    extra_headers: &str,
    on_chunk: &mut dyn FnMut(u64),
) -> Result<Response, String> {
    let session = open_session()?;
    let headers = format!("User-Agent: RAM Pilot/{CURRENT_VERSION}\r\n{extra_headers}");
    let headers_w = wide(&headers);
    // WinHttpSendRequest сам считает длину, завершающий ноль не нужен.
    let headers_slice = &headers_w[..headers_w.len() - 1];
    let verb_w = wide("GET");
    let mut url = url.to_owned();

    for _ in 0..5 {
        let (host, path) = split_https(&url)?;
        let host_w = wide(&host);
        let path_w = wide(&path);

        let connect = unsafe {
            WinHttpConnect(
                session.0,
                PCWSTR(host_w.as_ptr()),
                INTERNET_DEFAULT_HTTPS_PORT,
                0,
            )
        };
        if connect.is_null() {
            return Err(last_error(tr(
                "Не удалось подключиться к серверу",
                "Could not connect to the server",
            )));
        }
        let connect = Internet(connect);

        let request = unsafe {
            WinHttpOpenRequest(
                connect.0,
                PCWSTR(verb_w.as_ptr()),
                PCWSTR(path_w.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            )
        };
        if request.is_null() {
            return Err(last_error(tr(
                "Не удалось создать HTTP-запрос",
                "Could not create the HTTP request",
            )));
        }
        let request = Internet(request);

        if unsafe { WinHttpSendRequest(request.0, Some(headers_slice), None, 0, 0, 0) }.is_err() {
            return Err(last_error(tr(
                "Не удалось отправить запрос",
                "Could not send the request",
            )));
        }
        if unsafe { WinHttpReceiveResponse(request.0, std::ptr::null_mut()) }.is_err() {
            return Err(last_error(tr(
                "Сервер не ответил",
                "The server did not respond",
            )));
        }

        let status = query_status(request.0)?;
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let location = query_location(request.0)?;
            url = if location.starts_with("https://") {
                location
            } else if location.starts_with('/') {
                format!("https://{host}{location}")
            } else {
                return Err(tr(
                    "Сервер вернул непонятное перенаправление.",
                    "The server returned an invalid redirect.",
                )
                .to_owned());
            };
            continue;
        }

        let mut body = Vec::new();
        let mut buf = [0u8; 16 * 1024];
        loop {
            let mut read: u32 = 0;
            if unsafe {
                WinHttpReadData(
                    request.0,
                    buf.as_mut_ptr() as *mut c_void,
                    buf.len() as u32,
                    &mut read,
                )
            }
            .is_err()
            {
                return Err(last_error(tr(
                    "Не удалось прочитать ответ сервера",
                    "Could not read the server response",
                )));
            }
            if read == 0 {
                break;
            }
            body.extend_from_slice(&buf[..read as usize]);
            on_chunk(read as u64);
        }
        return Ok(Response { status, body });
    }

    Err(tr("Слишком много перенаправлений.", "Too many redirects.").to_owned())
}

fn query_status(request: *mut c_void) -> Result<u32, String> {
    let mut status: u32 = 0;
    let mut len = size_of::<u32>() as u32;
    let mut index: u32 = 0;
    let result = unsafe {
        WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            HEADER_NAME_BY_INDEX,
            Some(&mut status as *mut u32 as *mut c_void),
            &mut len,
            &mut index,
        )
    };
    result.map_err(|_| {
        last_error(tr(
            "Не удалось узнать статус ответа",
            "Could not read the response status",
        ))
    })?;
    Ok(status)
}

fn query_location(request: *mut c_void) -> Result<String, String> {
    let mut buf = [0u16; 2048];
    let mut len = (buf.len() * size_of::<u16>()) as u32;
    let mut index: u32 = 0;
    let result = unsafe {
        WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_LOCATION,
            HEADER_NAME_BY_INDEX,
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut len,
            &mut index,
        )
    };
    result.map_err(|_| {
        last_error(tr(
            "Не удалось прочитать перенаправление",
            "Could not read the redirect",
        ))
    })?;
    // При успехе длина приходит в байтах без завершающего нуля.
    let chars = (len as usize / size_of::<u16>()).min(buf.len());
    let location = String::from_utf16_lossy(&buf[..chars]);
    Ok(location.trim_end_matches('\0').trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_versions_are_detected() {
        assert!(is_newer("0.3.0", "0.2.0"));
        assert!(is_newer("v0.10.0", "0.9.9"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(is_newer("0.2.1", "0.2.0"));
    }

    #[test]
    fn same_or_older_versions_are_not_newer() {
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("v0.2", "0.2.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
        assert!(!is_newer("0.2.0-beta", "0.2.0"));
        assert!(!is_newer("0.2.0", "0.2"));
        assert!(!is_newer("", "0.2.0"));
    }

    #[test]
    fn https_urls_are_split_into_host_and_path() {
        assert_eq!(
            split_https("https://api.github.com/repos/a/b/releases/latest").unwrap(),
            (
                "api.github.com".to_owned(),
                "/repos/a/b/releases/latest".to_owned()
            )
        );
        assert_eq!(
            split_https("https://example.com").unwrap(),
            ("example.com".to_owned(), "/".to_owned())
        );
        assert!(split_https("http://example.com").is_err());
        assert!(split_https("https:///path").is_err());
    }

    #[test]
    fn unsafe_file_names_are_cleaned() {
        assert_eq!(
            safe_file_name("ram-pilot-v0.3.0-windows-x64.zip"),
            "ram-pilot-v0.3.0-windows-x64.zip"
        );
        assert_eq!(safe_file_name("../../evil.exe"), "evil.exe");
        assert_eq!(safe_file_name("a b\\c:d.zip"), "c_d.zip");
        assert_eq!(safe_file_name(".."), "ram-pilot-update.zip");
    }

    #[test]
    fn powershell_single_quotes_are_doubled() {
        assert_eq!(ps_quote("C:\\it's here.zip"), "C:\\it''s here.zip");
    }

    #[test]
    fn old_exe_lives_next_to_the_current_one() {
        assert_eq!(
            old_exe_path(Path::new("C:\\Apps\\ram-pilot.exe")),
            PathBuf::from("C:\\Apps\\ram-pilot.exe.old")
        );
        assert_eq!(
            old_exe_path(Path::new("C:\\Apps\\ram-pilot")),
            PathBuf::from("C:\\Apps\\ram-pilot.old")
        );
    }

    #[test]
    fn missing_or_fake_update_file_is_rejected() {
        let dir = std::env::temp_dir().join("ram-pilot-update-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("ram-pilot.exe");
        std::fs::write(&fake, b"MZ").unwrap();
        assert!(verify_pe(&fake).is_err());
        assert!(prepare_update(&dir.join("nope.zip"), "a.zip", &dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_exe_must_be_named_ram_pilot() {
        let dir = std::env::temp_dir().join("ram-pilot-update-exe-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("helper.exe"), b"x").unwrap();
        assert!(find_update_exe(&dir).is_none());
        std::fs::write(dir.join("RAM-Pilot.exe"), b"x").unwrap();
        assert_eq!(find_update_exe(&dir), Some(dir.join("RAM-Pilot.exe")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_asset_prefers_portable_zip() {
        assert_eq!(
            windows_asset_rank("ram-pilot-v0.4.0-windows-x64.zip"),
            Some((0, 0))
        );
        assert_eq!(
            windows_asset_rank("ram-pilot-v0.4.0-windows-x64.exe"),
            Some((1, 0))
        );
        assert!(windows_asset_rank("ram-pilot-setup-0.4.0-windows-x64.exe").is_none());
        assert!(windows_asset_rank("ram-pilot-v0.4.0-windows-arm64.zip").is_none());
        assert!(windows_asset_rank("notes.txt").is_none());
    }
}
