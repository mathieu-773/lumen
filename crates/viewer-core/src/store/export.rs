//! Smart Export Engine (`.txt`, `.csv`, `.xmp`) per specification §8.
//! Strictly non-destructive: never alters original media files.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::metadata::timestamp::{format_iso_offset, format_local_iso_for_csv};
use crate::model::{ExportFormat, ExportRequest, ExportSummary, MediaItem};

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("XMP export alongside original media requires explicit confirmation")]
    ConfirmationRequired,
    #[error("io error: {0}")]
    Io(#[from] io::Error),
}

/// Filter items and write the requested export format synchronously (call from a worker thread).
pub fn run_export(items: &[MediaItem], req: &ExportRequest) -> Result<ExportSummary, ExportError> {
    if req.format == ExportFormat::Xmp
        && req.xmp_alongside_originals
        && !req.xmp_alongside_confirmed
    {
        return Err(ExportError::ConfirmationRequired);
    }

    let selected: Vec<&MediaItem> = items.iter().filter(|it| req.filter.matches(it)).collect();
    let mut written_files = Vec::new();

    match req.format {
        ExportFormat::Txt => {
            if let Some(parent) = req.output_path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent)?;
                }
            }
            let mut out = String::new();
            for item in &selected {
                let path_str = display_export_path(
                    &item.last_known_path,
                    req.base_folder.as_deref(),
                    req.relative_paths,
                );
                out.push_str(&path_str);
                out.push('\n');
            }
            write_atomic(&req.output_path, out.as_bytes())?;
            written_files.push(req.output_path.clone());
        }
        ExportFormat::Csv => {
            if let Some(parent) = req.output_path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent)?;
                }
            }
            let mut out = String::from(
                "path,filename,media_type,local_time,tz_offset,location,rating,is_favorite,is_rejected,needs_refocus,rotation_deg\n",
            );
            for item in &selected {
                let path_str = display_export_path(
                    &item.last_known_path,
                    req.base_folder.as_deref(),
                    req.relative_paths,
                );
                let local_time = format_local_iso_for_csv(item.captured_utc_ms, item.tz_offset_min);
                let tz_offset = item
                    .tz_offset_min
                    .map(format_iso_offset)
                    .unwrap_or_default();
                let location = item.location_label.as_deref().unwrap_or("");
                let row = [
                    csv_escape(&path_str),
                    csv_escape(item.file_name()),
                    item.media_type.as_db_str().to_string(),
                    csv_escape(&local_time),
                    csv_escape(&tz_offset),
                    csv_escape(location),
                    item.rating.to_string(),
                    (item.is_favorite as u8).to_string(),
                    (item.is_rejected as u8).to_string(),
                    (item.needs_refocus as u8).to_string(),
                    item.rotation_deg.to_string(),
                ]
                .join(",");
                out.push_str(&row);
                out.push('\n');
            }
            write_atomic(&req.output_path, out.as_bytes())?;
            written_files.push(req.output_path.clone());
        }
        ExportFormat::Xmp => {
            if !req.xmp_alongside_originals {
                fs::create_dir_all(&req.output_path)?;
            }
            for item in &selected {
                let xmp_path = if req.xmp_alongside_originals {
                    PathBuf::from(format!("{}.xmp", item.last_known_path.display()))
                } else {
                    let fname = format!("{}.xmp", item.file_name());
                    req.output_path.join(fname)
                };
                let xml = render_xmp_sidecar(item);
                write_atomic(&xmp_path, xml.as_bytes())?;
                written_files.push(xmp_path);
            }
        }
    }

    Ok(ExportSummary {
        format: req.format,
        item_count: selected.len(),
        written_files,
    })
}

/// Map non-destructive rotation degrees to TIFF/EXIF `Orientation` tag value.
pub fn rotation_to_tiff_orientation(rotation_deg: u16) -> u16 {
    match rotation_deg % 360 {
        90 => 6,
        180 => 3,
        270 => 8,
        _ => 1,
    }
}

/// Render an Adobe/Darktable-compatible XMP sidecar XML document.
pub fn render_xmp_sidecar(item: &MediaItem) -> String {
    let rating = if item.is_rejected { -1 } else { item.rating as i32 };
    let label = if item.is_rejected {
        "Rejected"
    } else if item.is_favorite {
        "Favorite"
    } else {
        ""
    };
    let reject_val = if item.is_rejected { "true" } else { "false" };
    let orientation = rotation_to_tiff_orientation(item.rotation_deg);

    format!(
        r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="Lumen v1.0">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:xmp="http://ns.adobe.com/xap/1.0/"
    xmlns:tiff="http://ns.adobe.com/tiff/1.0/"
    xmp:Rating="{rating}"
    xmp:Label="{label}"
    xmp:Reject="{reject_val}"
    tiff:Orientation="{orientation}"/>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>
"#
    )
}

fn display_export_path(path: &Path, base: Option<&Path>, relative: bool) -> String {
    if relative {
        if let Some(b) = base {
            if let Ok(rel) = path.strip_prefix(b) {
                return rel.to_string_lossy().into_owned();
            }
        }
    }
    path.to_string_lossy().into_owned()
}

fn csv_escape(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("lumen_tmp");
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.flush()?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}
