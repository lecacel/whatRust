//! Sandboxed in-app file preview (Gregory fork).
//!
//! Ported from Zeph (MIT, Copyright (c) 2026 JizdanYr) and trimmed to the
//! formats Gregory needs: XLSX/CSV sheets, DOCX, PDF and ZIP listings.
//! Files are parsed locally into structured JSON (never raw HTML) and shown
//! in a dedicated local window (`preview`); nothing is sent to a server and
//! macros/scripts inside documents are never executed. Legacy binary `.xls`
//! is reported as unsupported instead of being guessed at.

#[allow(dead_code)]
mod colors;
mod docx;
mod docx_lists;
mod docx_props;
mod numfmt;
mod sheet;
mod xml;

#[cfg(test)]
mod docx_tests;

use crate::archive::{self, ZipEntryInfo};
use crate::i18n::{tr, trf};
use docx::DocxDocument;
use quick_xml::escape::resolve_xml_entity;
use quick_xml::events::{BytesRef, BytesStart, Event};
use quick_xml::Reader;
use serde::Serialize;
use sheet::SheetData;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{AppHandle, Manager, Webview, WebviewUrl, WebviewWindowBuilder};

const MAX_PDF_BYTES: u64 = 30 * 1024 * 1024;
const MAX_TEXT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub struct PreviewState(Mutex<PreviewInner>);

#[derive(Default)]
struct PreviewInner {
    next_id: u64,
    current: Option<PreviewSession>,
}

#[derive(Clone)]
struct PreviewSession {
    id: u64,
    path: PathBuf,
    name: String,
    extracted_sample: Option<PathBuf>,
}

impl PreviewState {
    fn start_session(&self, path: PathBuf) -> (u64, String) {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "preview".into());
        let mut inner = self.0.lock().unwrap_or_else(|e| e.into_inner());
        inner.next_id += 1;
        let id = inner.next_id;
        inner.current = Some(PreviewSession {
            id,
            path,
            name: name.clone(),
            extracted_sample: None,
        });
        (id, name)
    }

    fn current(&self) -> Option<PreviewSession> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .current
            .clone()
    }
}

fn ensure_preview_window(window: &Webview, app: &AppHandle) -> Result<(), String> {
    if window.label() != "preview"
        || !window
            .url()
            .is_ok_and(|u| crate::integration::local_url(&u))
    {
        return Err("forbidden".into());
    }
    crate::lock::require_unlocked(app)
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "content_type", rename_all = "snake_case")]
pub enum PreviewContent {
    Pdf {
        data_b64: String,
    },
    Docx(Box<DocxDocument>),
    Xlsx {
        sheets: Vec<SheetData>,
    },
    Csv {
        rows: Vec<Vec<String>>,
        raw: String,
        truncated: bool,
    },
    Zip {
        entries: Vec<ZipEntryInfo>,
        total_files: usize,
        total_uncompressed: u64,
    },
    Unsupported {
        reason: String,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct PreviewPayload {
    pub id: u64,
    pub name: String,
    pub ext: String,
    pub size_bytes: u64,
    pub is_temp: bool,
    pub can_open: bool,
    pub can_reveal: bool,
    #[serde(flatten)]
    pub content: PreviewContent,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExtractResultView {
    pub count: usize,
    pub folder_name: String,
    pub skipped: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Pdf,
    Docx,
    Xlsx,
    Csv(char),
    Zip,
    LegacyXls,
    Unsupported,
}

pub fn classify_extension(ext: &str) -> FileKind {
    match ext.to_ascii_lowercase().as_str() {
        "pdf" => FileKind::Pdf,
        "docx" | "docm" | "dotx" => FileKind::Docx,
        "xlsx" | "xlsm" | "xltx" => FileKind::Xlsx,
        "xls" => FileKind::LegacyXls,
        "csv" => FileKind::Csv(','),
        "tsv" => FileKind::Csv('\t'),
        "zip" => FileKind::Zip,
        _ => FileKind::Unsupported,
    }
}

/// Whether the download toast should offer a Preview button for `path`.
pub fn is_previewable(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| classify_extension(ext) != FileKind::Unsupported)
}

fn read_capped_text(path: &Path) -> Result<(String, bool), String> {
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    (&mut f)
        .take(MAX_TEXT_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    let truncated = buf.len() > MAX_TEXT_BYTES;
    if truncated {
        buf.truncate(MAX_TEXT_BYTES);
    }
    Ok((String::from_utf8_lossy(&buf).into_owned(), truncated))
}

fn unreadable(reason: &str) -> PreviewContent {
    PreviewContent::Unsupported {
        reason: trf("Não foi possível ler o documento: {0}", &[&reason]),
    }
}

fn build_payload(session: &PreviewSession) -> Result<PreviewPayload, String> {
    let meta = std::fs::metadata(&session.path)
        .map_err(|_| tr("Arquivo não encontrado ou já removido.").into_owned())?;
    let size_bytes = meta.len();
    let ext = session
        .path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();

    let content = match classify_extension(&ext) {
        FileKind::Pdf => {
            if size_bytes > MAX_PDF_BYTES {
                PreviewContent::Unsupported {
                    reason: trf(
                        "Arquivo grande demais para visualização ({0} MB).",
                        &[&(MAX_PDF_BYTES / (1024 * 1024))],
                    ),
                }
            } else {
                let bytes = std::fs::read(&session.path).map_err(|e| e.to_string())?;
                let mut data_b64 = String::new();
                crate::window::base64_encode_into(&mut data_b64, &bytes);
                PreviewContent::Pdf { data_b64 }
            }
        }
        FileKind::Csv(preferred) => {
            let (raw, cut) = read_capped_text(&session.path)?;
            let delimiter = if preferred == '\t' {
                '\t'
            } else {
                sheet::detect_csv_delimiter(&raw)
            };
            let (rows, more) = sheet::parse_csv(&raw, delimiter, sheet::MAX_ROWS);
            PreviewContent::Csv {
                rows,
                raw,
                truncated: cut || more,
            }
        }
        FileKind::Docx => match docx::parse_docx(&session.path) {
            Ok(doc) => PreviewContent::Docx(Box::new(doc)),
            Err(e) => unreadable(&e),
        },
        FileKind::Xlsx => match sheet::parse_xlsx(&session.path) {
            Ok(sheets) => PreviewContent::Xlsx { sheets },
            Err(e) => unreadable(&e),
        },
        FileKind::Zip => match archive::list_entries(&session.path) {
            Ok(entries) => {
                let total_files = entries.iter().filter(|e| !e.is_dir).count();
                let total_uncompressed = entries.iter().map(|e| e.uncompressed_size).sum();
                PreviewContent::Zip {
                    entries,
                    total_files,
                    total_uncompressed,
                }
            }
            Err(e) => PreviewContent::Unsupported { reason: e },
        },
        FileKind::LegacyXls => PreviewContent::Unsupported {
            reason: tr(
                "Arquivos .xls antigos não têm visualização. Abra no Excel ou salve como .xlsx.",
            )
            .into_owned(),
        },
        FileKind::Unsupported => PreviewContent::Unsupported {
            reason: tr("Visualização não disponível para este tipo de arquivo.").into_owned(),
        },
    };

    Ok(PreviewPayload {
        id: session.id,
        name: session.name.clone(),
        ext,
        size_bytes,
        is_temp: false,
        can_open: !crate::downloads::is_risky(&session.path),
        can_reveal: true,
        content,
    })
}

fn append_ref(out: &mut String, e: &BytesRef<'_>) {
    if let Ok(Some(ch)) = e.resolve_char_ref() {
        out.push(ch);
    } else if let Ok(name) = e.decode() {
        if let Some(resolved) = resolve_xml_entity(&name) {
            out.push_str(resolved);
        }
    }
}

fn attr_local_value(e: &BytesStart<'_>, reader: &Reader<&[u8]>, local: &[u8]) -> Option<String> {
    for attr in e.attributes().flatten() {
        if attr.key.local_name().as_ref() == local {
            if let Ok(v) = attr.decode_and_unescape_value(reader.decoder()) {
                return Some(v.into_owned());
            }
        }
    }
    None
}

fn is_safe_href(href: &str) -> bool {
    let lower = href.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
}

fn resolve_rel_target(base_dir: &str, target: &str) -> String {
    let trimmed = target.trim();
    if let Some(abs) = trimmed.strip_prefix('/') {
        return abs.trim_start_matches('/').to_string();
    }
    let mut parts: Vec<&str> = base_dir.split('/').filter(|s| !s.is_empty()).collect();
    for seg in trimmed.split(['/', '\\']) {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

#[derive(Default)]
struct Rels {
    links: HashMap<String, String>,
    images: HashMap<String, String>,
    targets: HashMap<String, String>,
}

fn parse_rels(xml_bytes: &[u8], base_dir: &str) -> Rels {
    let mut out = Rels::default();
    let Ok(xml) = std::str::from_utf8(xml_bytes) else {
        return out;
    };
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e))
                if e.local_name().as_ref() == b"Relationship" =>
            {
                let id = attr_local_value(e, &reader, b"Id").unwrap_or_default();
                let kind = attr_local_value(e, &reader, b"Type").unwrap_or_default();
                let target = attr_local_value(e, &reader, b"Target").unwrap_or_default();
                let external = attr_local_value(e, &reader, b"TargetMode")
                    .is_some_and(|m| m.eq_ignore_ascii_case("External"));
                if id.is_empty() || target.is_empty() {
                    buf.clear();
                    continue;
                }
                if kind.ends_with("/hyperlink") || external {
                    if is_safe_href(&target) {
                        out.links.insert(id, target);
                    }
                } else {
                    let resolved = resolve_rel_target(base_dir, &target);
                    if kind.ends_with("/image") {
                        out.images.insert(id.clone(), resolved.clone());
                    }
                    out.targets.insert(id, resolved);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

fn image_data_url(zip_entry_name: &str, bytes: &[u8]) -> Option<String> {
    let ext = zip_entry_name.rsplit('.').next()?.to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        _ => return None,
    };
    let mut out = format!("data:{mime};base64,");
    crate::window::base64_encode_into(&mut out, bytes);
    Some(out)
}

/// Open (or reuse) the singleton local preview window for `path`.
pub fn open_preview_window(app: &AppHandle, path: PathBuf) {
    let (id, name) = app.state::<PreviewState>().start_session(path);
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(w) = handle.get_webview_window("preview") {
            let _ = w.set_title(&format!("whatRust — {name}"));
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
            let _ = w.eval(format!(
                "window.__whatrustPreviewLoad&&window.__whatrustPreviewLoad({id});"
            ));
            return;
        }
        let builder =
            WebviewWindowBuilder::new(&handle, "preview", WebviewUrl::App("preview.html".into()))
                .title(format!("whatRust — {name}"))
                .inner_size(960.0, 720.0)
                .min_inner_size(520.0, 400.0)
                .center()
                .focused(true)
                .initialization_script(crate::i18n::init_script());
        match builder.build() {
            Ok(_) => crate::dlog::log("preview: window opened"),
            Err(e) => crate::dlog::log(&format!("preview: window build failed: {e}")),
        }
    });
}

/// Open the download identified by `id` in the local preview window. The
/// WhatsApp page only ever sends the id; the path stays in Rust.
#[tauri::command]
pub fn preview_download(window: Webview, app: AppHandle, id: u64) -> Result<(), String> {
    crate::integration::remote(&window)?;
    crate::lock::require_unlocked(&app)?;
    let path = app
        .state::<crate::downloads::Downloads>()
        .path(id)
        .ok_or_else(|| tr("Download não encontrado").into_owned())?;
    open_preview_window(&app, path);
    Ok(())
}

/// Pick a local file from Settings and preview it.
#[tauri::command]
pub async fn pick_preview_file(window: Webview, app: AppHandle) -> Result<bool, String> {
    if window.label() != "settings"
        || !window
            .url()
            .is_ok_and(|u| crate::integration::local_url(&u))
    {
        return Err("forbidden".into());
    }
    crate::lock::require_unlocked(&app)?;
    use tauri_plugin_dialog::DialogExt;
    let picked = app
        .dialog()
        .file()
        .set_title(tr("Visualizar arquivo"))
        .add_filter(
            "Excel / Word / PDF / ZIP / CSV",
            &["xlsx", "xlsm", "xls", "docx", "pdf", "zip", "csv", "tsv"],
        )
        .set_parent(&window.window())
        .blocking_pick_file();
    let Some(picked) = picked else {
        return Ok(false);
    };
    let path = picked.into_path().map_err(|e| e.to_string())?;
    open_preview_window(&app, path);
    Ok(true)
}

/// Read & parse the currently loaded preview file for `preview.html`.
#[tauri::command]
pub async fn get_preview_data(window: Webview, app: AppHandle) -> Result<PreviewPayload, String> {
    ensure_preview_window(&window, &app)?;
    let session = app
        .state::<PreviewState>()
        .current()
        .ok_or_else(|| tr("Arquivo não encontrado ou já removido.").into_owned())?;
    tauri::async_runtime::spawn_blocking(move || build_payload(&session))
        .await
        .map_err(|e| e.to_string())?
}

/// Extract a previewed ZIP flat into a folder the user picks. Entry names are
/// sanitized by `archive::extract_flat_to_dir`; nothing is executed.
#[tauri::command]
pub async fn extract_preview_zip(
    window: Webview,
    app: AppHandle,
) -> Result<Option<ExtractResultView>, String> {
    ensure_preview_window(&window, &app)?;
    let session = app
        .state::<PreviewState>()
        .current()
        .ok_or_else(|| tr("Arquivo não encontrado ou já removido.").into_owned())?;
    use tauri_plugin_dialog::DialogExt;
    let Some(picked) = app
        .dialog()
        .file()
        .set_title(tr("Extrair para pasta…"))
        .set_parent(&window.window())
        .blocking_pick_folder()
    else {
        return Ok(None);
    };
    let dir = picked.into_path().map_err(|e| e.to_string())?;
    crate::downloads::validate_dir(&dir)?;
    let folder_name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| dir.to_string_lossy().into_owned());
    let zip_path = session.path.clone();
    let res =
        tauri::async_runtime::spawn_blocking(move || archive::extract_flat_to_dir(&zip_path, &dir))
            .await
            .map_err(|e| e.to_string())??;
    if let Some(sample) = res.extracted.first() {
        let state = app.state::<PreviewState>();
        let mut inner = state.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = inner.current.as_mut().filter(|s| s.id == session.id) {
            s.extracted_sample = Some(sample.clone());
        }
    }
    Ok(Some(ExtractResultView {
        count: res.extracted.len(),
        folder_name,
        skipped: res.skipped,
    }))
}

/// Open the previewed file in its default OS application.
#[tauri::command]
pub fn open_preview_external(window: Webview, app: AppHandle) -> Result<(), String> {
    ensure_preview_window(&window, &app)?;
    let session = app
        .state::<PreviewState>()
        .current()
        .ok_or_else(|| tr("Arquivo não encontrado ou já removido.").into_owned())?;
    if crate::downloads::is_risky(&session.path) {
        crate::opener::reveal_file(&app, session.path);
        return Err(
            tr("Este tipo de arquivo não pode ser aberto diretamente; abrindo na pasta.")
                .into_owned(),
        );
    }
    crate::opener::open_file(&app, session.path);
    Ok(())
}

/// Reveal the previewed (or first extracted) file in the file manager.
#[tauri::command]
pub fn reveal_preview_file(window: Webview, app: AppHandle) -> Result<(), String> {
    ensure_preview_window(&window, &app)?;
    let session = app
        .state::<PreviewState>()
        .current()
        .ok_or_else(|| tr("Arquivo não encontrado ou já removido.").into_owned())?;
    let target = session.extracted_sample.unwrap_or(session.path);
    crate::opener::reveal_file(&app, target);
    Ok(())
}

/// Open an http/https/mailto link clicked inside a previewed Word doc.
#[tauri::command]
pub fn open_preview_link(window: Webview, app: AppHandle, url: String) -> Result<(), String> {
    ensure_preview_window(&window, &app)?;
    let parsed: tauri::Url = url.parse().map_err(|_| "invalid url".to_string())?;
    if !crate::opener::is_openable_external(&parsed) {
        return Err("refused scheme".into());
    }
    crate::opener::open_url(&app, parsed);
    Ok(())
}

#[tauri::command]
pub fn close_preview(window: Webview, app: AppHandle) -> Result<(), String> {
    ensure_preview_window(&window, &app)?;
    let _ = window.window().close();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_classification_covers_core_formats() {
        assert_eq!(classify_extension("DOCX"), FileKind::Docx);
        assert_eq!(classify_extension("xlsx"), FileKind::Xlsx);
        assert_eq!(classify_extension("xls"), FileKind::LegacyXls);
        assert_eq!(classify_extension("pdf"), FileKind::Pdf);
        assert_eq!(classify_extension("zip"), FileKind::Zip);
        assert_eq!(classify_extension("exe"), FileKind::Unsupported);
        assert!(is_previewable(Path::new("LDO 1 DES.xlsx")));
        assert!(!is_previewable(Path::new("setup.exe")));
    }

    #[test]
    fn legacy_xls_and_corrupt_xlsx_fail_clearly() {
        let dir = std::env::temp_dir().join(format!("whatrust-preview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let xls = dir.join("old.xls");
        std::fs::write(&xls, b"not really xls").unwrap();
        let session = PreviewSession {
            id: 1,
            path: xls,
            name: "old.xls".into(),
            extracted_sample: None,
        };
        assert!(matches!(
            build_payload(&session).unwrap().content,
            PreviewContent::Unsupported { .. }
        ));
        let bad = dir.join("bad.xlsx");
        std::fs::write(&bad, b"garbage").unwrap();
        let session = PreviewSession {
            id: 2,
            path: bad,
            name: "bad.xlsx".into(),
            extracted_sample: None,
        };
        assert!(matches!(
            build_payload(&session).unwrap().content,
            PreviewContent::Unsupported { .. }
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
