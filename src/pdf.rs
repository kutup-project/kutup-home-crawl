//! PDFs: text per page (pdftotext) and pages rendered as JPEG images (pdftoppm), for models
//! that can look at scans, charts and tables. poppler runs as a separate process with a time
//! limit, on a private copy of the file.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use crate::config;

/// Text of a PDF, ready for the `markdown` format.
pub struct PdfText {
    pub markdown: String,
    pub pages: usize,
    pub title: Option<String>,
}

pub fn is_pdf(content_type: &str, body: &[u8]) -> bool {
    content_type.contains("application/pdf") || body.starts_with(b"%PDF-")
}

/// Extracts the text layer, page by page (`<!-- page N -->` before each page).
pub async fn text(cfg: &config::Pdf, data: &[u8]) -> Result<PdfText, String> {
    let file = TempFile::write(data).await?;
    let info = run(cfg, &cfg.pdfinfo, &[file.path_str()])
        .await
        .unwrap_or_default();
    let info = String::from_utf8_lossy(&info);
    let field = |name: &str| {
        info.lines()
            .find_map(|l| l.strip_prefix(name))
            .map(|v| v.trim_start_matches(':').trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let pages: usize = field("Pages").and_then(|p| p.parse().ok()).unwrap_or(0);
    let last = cfg.max_text_pages.to_string();
    let out = run(
        cfg,
        &cfg.pdftotext,
        &["-enc", "UTF-8", "-l", &last, file.path_str(), "-"],
    )
    .await?;
    let text = String::from_utf8_lossy(&out);
    let mut md = String::new();
    let mut with_text = 0;
    // pdftotext ends every page with a form feed
    for (i, page) in text.split('\u{c}').enumerate() {
        let page = page.trim();
        if page.is_empty() {
            continue;
        }
        with_text += 1;
        if !md.is_empty() {
            md.push_str("\n\n");
        }
        md.push_str(&format!("<!-- page {} -->\n\n{page}", i + 1));
    }
    let pages = pages.max(with_text);
    if with_text == 0 {
        md = format!(
            "(This PDF has no text layer, it is probably scanned: {pages} page(s). \
             Render its pages as images to read it.)"
        );
    } else if pages > cfg.max_text_pages {
        md.push_str(&format!(
            "\n\n(Text stops after page {} of {pages}.)",
            cfg.max_text_pages
        ));
    }
    Ok(PdfText {
        markdown: md,
        pages,
        title: field("Title"),
    })
}

/// Number of pages (pdfinfo).
pub async fn page_count(cfg: &config::Pdf, data: &[u8]) -> Result<usize, String> {
    let file = TempFile::write(data).await?;
    let info = run(cfg, &cfg.pdfinfo, &[file.path_str()]).await?;
    String::from_utf8_lossy(&info)
        .lines()
        .find_map(|l| l.strip_prefix("Pages:"))
        .and_then(|p| p.trim().parse().ok())
        .ok_or_else(|| "not a readable PDF".to_string())
}

/// Renders one page (1-based) as a JPEG whose longer side is at most `image_max_px`.
pub async fn render_page(cfg: &config::Pdf, data: &[u8], page: usize) -> Result<Vec<u8>, String> {
    let file = TempFile::write(data).await?;
    let out = file.0.with_extension("page");
    let n = page.to_string();
    let scale = cfg.image_max_px.to_string();
    let quality = format!("quality={}", cfg.jpeg_quality);
    let out_str = out.to_string_lossy().to_string();
    run(
        cfg,
        &cfg.pdftoppm,
        &[
            "-f",
            &n,
            "-l",
            &n,
            "-scale-to",
            &scale,
            "-jpeg",
            "-jpegopt",
            &quality,
            "-singlefile",
            file.path_str(),
            &out_str,
        ],
    )
    .await?;
    let jpg = out.with_extension("page.jpg");
    let bytes = tokio::fs::read(&jpg)
        .await
        .map_err(|_| format!("page {page} could not be rendered"));
    let _ = tokio::fs::remove_file(&jpg).await;
    bytes
}

/// Parses "1-3,5" or [1, 2] style page lists into sorted, unique 1-based numbers.
pub fn parse_pages(spec: &str, total: usize) -> Result<Vec<usize>, String> {
    let mut out = Vec::new();
    for part in spec.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (a, b) = match part.split_once('-') {
            Some((a, b)) => (a.trim(), b.trim()),
            None => (part, part),
        };
        let a: usize = a.parse().map_err(|_| format!("invalid page {part:?}"))?;
        let b: usize = if b.is_empty() {
            total
        } else {
            b.parse().map_err(|_| format!("invalid page {part:?}"))?
        };
        if a == 0 || b < a {
            return Err(format!("invalid page range {part:?}"));
        }
        out.extend(a..=b.min(total.max(a)));
    }
    out.sort_unstable();
    out.dedup();
    if let Some(p) = out.iter().find(|&&p| p > total) {
        return Err(format!(
            "page {p} is past the end (the PDF has {total} pages)"
        ));
    }
    if out.is_empty() {
        return Err("no pages given".into());
    }
    Ok(out)
}

async fn run(cfg: &config::Pdf, program: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| format!("{program} is not available (install poppler-utils)"))?;
    let out = tokio::time::timeout(
        Duration::from_secs(cfg.timeout_secs),
        child.wait_with_output(),
    )
    .await
    .map_err(|_| "the PDF took too long to process".to_string())?
    .map_err(|_| "the PDF could not be processed".to_string())?;
    if !out.status.success() {
        return Err("not a readable PDF".into());
    }
    Ok(out.stdout)
}

/// A private copy of the PDF, removed when dropped.
struct TempFile(PathBuf);

impl TempFile {
    async fn write(data: &[u8]) -> Result<Self, String> {
        let path = std::env::temp_dir().join(format!("kutup-crawl-{}.pdf", uuid::Uuid::new_v4()));
        tokio::fs::write(&path, data)
            .await
            .map_err(|_| "could not store the PDF".to_string())?;
        Ok(Self(path))
    }

    fn path_str(&self) -> &str {
        self.0.to_str().unwrap_or_default()
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(Path::new(&self.0).with_extension("page.jpg"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A two-page PDF with one line of text on each page.
    fn sample_pdf() -> Vec<u8> {
        let page = |text: &str| format!("BT /F1 24 Tf 72 720 Td ({text}) Tj ET");
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R /Resources << /Font << /F1 7 0 R >> >> >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 6 0 R /Resources << /Font << /F1 7 0 R >> >> >>".to_string(),
            {
                let s = page("Hello first page");
                format!("<< /Length {} >>\nstream\n{s}\nendstream", s.len())
            },
            {
                let s = page("Second page text");
                format!("<< /Length {} >>\nstream\n{s}\nendstream", s.len())
            },
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = pdf.len();
        pdf.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes(),
        );
        for off in offsets {
            pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objs.len() + 1
            )
            .as_bytes(),
        );
        pdf
    }

    fn have_poppler() -> bool {
        std::process::Command::new("pdftotext")
            .arg("-v")
            .output()
            .is_ok()
    }

    #[tokio::test]
    async fn text_and_images() {
        if !have_poppler() {
            eprintln!("poppler-utils not installed, skipping");
            return;
        }
        let cfg = config::Pdf::default();
        let pdf = sample_pdf();
        assert!(is_pdf("application/octet-stream", &pdf));
        let t = text(&cfg, &pdf).await.unwrap();
        assert_eq!(t.pages, 2);
        assert!(
            t.markdown.contains("<!-- page 1 -->\n\nHello first page"),
            "{}",
            t.markdown
        );
        assert!(
            t.markdown.contains("<!-- page 2 -->\n\nSecond page text"),
            "{}",
            t.markdown
        );
        assert_eq!(page_count(&cfg, &pdf).await.unwrap(), 2);
        let jpg = render_page(&cfg, &pdf, 2).await.unwrap();
        assert!(jpg.starts_with(&[0xff, 0xd8]), "a JPEG");
        assert!(render_page(&cfg, &pdf, 5).await.is_err());
        assert!(text(&cfg, b"not a pdf").await.is_err());
    }

    #[test]
    fn page_lists() {
        assert_eq!(parse_pages("1-3,5, 2", 10).unwrap(), vec![1, 2, 3, 5]);
        assert_eq!(parse_pages("8-", 10).unwrap(), vec![8, 9, 10]);
        assert!(parse_pages("0", 10).is_err());
        assert!(parse_pages("3-1", 10).is_err());
        assert!(parse_pages("12", 10).is_err());
        assert!(parse_pages("", 10).is_err());
    }
}
