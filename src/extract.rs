//! HTML → readable Markdown, plus the page's metadata and links.

use dom_query::Document;
use dom_smoothie::Readability;
use serde::Serialize;
use url::Url;

/// What `formats` and `metadata` are built from.
#[derive(Debug, Clone, Default)]
pub struct Extracted {
    pub markdown: String,
    /// The cleaned HTML the Markdown was made from (main content unless asked otherwise).
    pub html: String,
    pub links: Vec<String>,
    pub meta: Meta,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Meta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub og_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub og_description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub og_image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published_time: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Options {
    pub only_main_content: bool,
    pub include_tags: Vec<String>,
    pub exclude_tags: Vec<String>,
    pub remove_base64_images: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            only_main_content: true,
            include_tags: Vec::new(),
            exclude_tags: Vec::new(),
            remove_base64_images: true,
        }
    }
}

/// Never part of readable content.
const ALWAYS_DROP: &str =
    "script, style, noscript, template, iframe, svg, canvas, object, embed, link, meta";
/// Page chrome dropped when only the main content is wanted and readability finds nothing.
const CHROME: &str = "nav, header, footer, aside, form, [role=navigation], [role=banner], \
                      [role=contentinfo], [aria-hidden=true], .cookie, #cookie-banner";
/// Below this much text, the readability result is not trusted.
const MIN_MAIN_TEXT: usize = 200;

pub fn extract(html: &str, url: &Url, opts: &Options) -> Extracted {
    let doc = Document::from(html);
    let meta = metadata(&doc);
    let links = links(&doc, url);
    absolutize(&doc, url);

    doc.select(ALWAYS_DROP).remove();
    for sel in &opts.exclude_tags {
        if let Some(s) = doc.try_select(sel) {
            s.remove();
        }
    }
    if opts.remove_base64_images {
        doc.select("img[src^='data:']").remove();
    }

    let content = if !opts.include_tags.is_empty() {
        opts.include_tags
            .iter()
            .filter_map(|sel| doc.try_select(sel))
            .flat_map(|s| s.iter().map(|n| n.html().to_string()).collect::<Vec<_>>())
            .collect::<Vec<_>>()
            .join("\n")
    } else if opts.only_main_content {
        main_content(&doc, url).unwrap_or_else(|| {
            doc.select(CHROME).remove();
            body_html(&doc)
        })
    } else {
        body_html(&doc)
    };

    Extracted {
        markdown: to_markdown(&content),
        html: content,
        links,
        meta,
    }
}

/// The article part of the page, if readability finds a convincing one.
fn main_content(doc: &Document, url: &Url) -> Option<String> {
    let mut r = Readability::new(doc.html().to_string(), Some(url.as_str()), None).ok()?;
    let article = r.parse().ok()?;
    (article.text_content.trim().chars().count() >= MIN_MAIN_TEXT)
        .then(|| article.content.to_string())
}

fn body_html(doc: &Document) -> String {
    let body = doc.select("body");
    if body.exists() {
        body.inner_html().to_string()
    } else {
        doc.html().to_string()
    }
}

pub fn to_markdown(html: &str) -> String {
    let conv = htmd::HtmlToMarkdown::builder()
        .skip_tags(vec![
            "script", "style", "noscript", "button", "input", "select",
        ])
        .build();
    let md = conv.convert(html).unwrap_or_default();
    tidy(&md)
}

/// Trims line ends and collapses runs of blank lines left by layout markup.
fn tidy(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    let mut blank = 0;
    for line in md.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
            out.push('\n');
        } else {
            blank = 0;
            if line.trim_start().starts_with('|') {
                out.push_str(&compact_table_row(line));
            } else {
                out.push_str(line);
            }
            out.push('\n');
        }
    }
    out.trim().to_string()
}

/// Drops the column padding of a Markdown table row ("| a      |" → "| a |", "|-----|" → "|---|").
fn compact_table_row(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let (mut spaces, mut dashes) = (0, 0);
    for c in line.trim().chars() {
        match c {
            ' ' => {
                spaces += 1;
                if spaces == 1 {
                    out.push(' ');
                }
            }
            '-' => {
                spaces = 0;
                dashes += 1;
                if dashes <= 3 {
                    out.push('-');
                }
            }
            _ => {
                spaces = 0;
                dashes = 0;
                out.push(c);
            }
        }
    }
    out
}

fn attr(doc: &Document, sel: &str, name: &str) -> Option<String> {
    doc.select(sel)
        .first()
        .attr(name)
        .map(|v| v.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|v| !v.is_empty())
}

fn metadata(doc: &Document) -> Meta {
    let title = Some(doc.select("title").first().text().to_string())
        .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|t| !t.is_empty());
    let og_title = attr(doc, "meta[property='og:title']", "content");
    Meta {
        title: title.or_else(|| og_title.clone()),
        description: attr(doc, "meta[name='description']", "content")
            .or_else(|| attr(doc, "meta[property='og:description']", "content")),
        language: attr(doc, "html", "lang"),
        og_title,
        og_description: attr(doc, "meta[property='og:description']", "content"),
        og_image: attr(doc, "meta[property='og:image']", "content"),
        published_time: attr(doc, "meta[property='article:published_time']", "content"),
    }
}

/// The page's `<base href>` resolved against its URL, or the URL itself.
fn base_url(doc: &Document, url: &Url) -> Url {
    doc.select("base[href]")
        .first()
        .attr("href")
        .and_then(|h| url.join(&h).ok())
        .unwrap_or_else(|| url.clone())
}

/// Rewrites link and image targets to absolute URLs, so the Markdown stands on its own.
fn absolutize(doc: &Document, url: &Url) {
    let base = base_url(doc, url);
    for (sel, attr) in [("a[href]", "href"), ("img[src]", "src")] {
        for node in doc.select(sel).nodes() {
            let Some(v) = node.attr(attr) else { continue };
            let v = v.trim();
            if v.starts_with('#') || v.starts_with("data:") {
                continue;
            }
            if let Ok(abs) = base.join(v) {
                node.set_attr(attr, abs.as_str());
            }
        }
    }
}

/// Absolute http(s) links of the page, in order, without fragments or duplicates.
pub fn links(doc: &Document, base: &Url) -> Vec<String> {
    let base = base_url(doc, base);
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for a in doc.select("a[href]").iter() {
        let Some(href) = a.attr("href") else { continue };
        let Ok(mut u) = base.join(href.trim()) else {
            continue;
        };
        if !matches!(u.scheme(), "http" | "https") {
            continue;
        }
        u.set_fragment(None);
        let s = u.to_string();
        if seen.insert(s.clone()) {
            out.push(s);
        }
    }
    out
}

/// Whether a page's content probably needs JavaScript to appear.
pub fn needs_js(html: &str, extracted: &Extracted) -> bool {
    let text = extracted
        .markdown
        .chars()
        .filter(|c| c.is_alphanumeric())
        .count();
    if text >= 400 {
        return false;
    }
    let lower = html.to_ascii_lowercase();
    text < 120
        || lower.contains("enable javascript")
        || lower.contains("javascript is required")
        || lower.contains("you need to enable javascript")
        || lower.contains("id=\"__next\"")
        || lower.contains("id=\"root\"></div>")
        || lower.contains("id=\"app\"></div>")
        || lower.contains("window.__nuxt__")
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"<!doctype html><html lang="en"><head>
        <title> Test   Page </title>
        <meta name="description" content="A page for tests.">
        <meta property="og:image" content="https://example.com/i.png">
        <style>p{color:red}</style><script>alert(1)</script></head>
        <body><nav><a href="/home">Home</a> <a href="/about#team">About</a></nav>
        <article><h1>Heading</h1>
        <p>First paragraph with enough words to look like an article body. It goes on for a while so the
        readability scoring has something to work with, talking about nothing in particular.</p>
        <p>Second paragraph, also fairly long, with a <a href="https://other.example/x">link</a> and more
        sentences that make it look like real prose instead of navigation or boilerplate text.</p>
        <p>Third paragraph to push the content length comfortably over the threshold used here.</p>
        <img src="data:image/png;base64,AAAA"></article>
        <footer>Copyright</footer></body></html>"#;

    #[test]
    fn extracts_main_content_and_metadata() {
        let url = Url::parse("https://example.com/post").unwrap();
        let e = extract(PAGE, &url, &Options::default());
        assert_eq!(e.meta.title.as_deref(), Some("Test Page"));
        assert_eq!(e.meta.description.as_deref(), Some("A page for tests."));
        assert_eq!(e.meta.language.as_deref(), Some("en"));
        assert!(e.markdown.contains("First paragraph"), "{}", e.markdown);
        assert!(e.markdown.contains("[link](https://other.example/x)"));
        let rel = extract(
            "<body><p><a href='/a/b'>rel</a> <img src='i.png' alt='pic'></p></body>",
            &url,
            &Options {
                only_main_content: false,
                ..Options::default()
            },
        );
        assert!(
            rel.markdown.contains("[rel](https://example.com/a/b)"),
            "{}",
            rel.markdown
        );
        assert!(
            rel.markdown.contains("![pic](https://example.com/i.png)"),
            "{}",
            rel.markdown
        );
        assert!(!e.markdown.contains("alert(1)") && !e.markdown.contains("color:red"));
        assert!(
            !e.markdown.contains("Copyright"),
            "footer dropped: {}",
            e.markdown
        );
        assert!(!e.markdown.contains("base64"));
        assert_eq!(
            e.links,
            vec![
                "https://example.com/home",
                "https://example.com/about",
                "https://other.example/x"
            ]
        );
    }

    #[test]
    fn full_page_and_tag_filters() {
        let url = Url::parse("https://example.com/").unwrap();
        let full = extract(
            PAGE,
            &url,
            &Options {
                only_main_content: false,
                ..Options::default()
            },
        );
        assert!(full.markdown.contains("Copyright"));
        let only_h1 = extract(
            PAGE,
            &url,
            &Options {
                include_tags: vec!["h1".into(), "not a [valid selector".into()],
                ..Options::default()
            },
        );
        assert_eq!(only_h1.markdown, "# Heading");
    }

    #[test]
    fn tables_are_compact() {
        let md = to_markdown(
            "<table><tr><th>Name</th><th>Value</th></tr>\
             <tr><td>a very long first cell</td><td>1</td></tr></table>",
        );
        assert!(md.contains("| Name | Value |"), "{md}");
        assert!(md.contains("| a very long first cell | 1 |"), "{md}");
        assert!(!md.contains("----"), "{md}");
    }

    #[test]
    fn detects_script_only_pages() {
        let url = Url::parse("https://spa.example/").unwrap();
        let spa =
            r#"<html><body><div id="root"></div><script src="/app.js"></script></body></html>"#;
        assert!(needs_js(spa, &extract(spa, &url, &Options::default())));
        assert!(!needs_js(PAGE, &extract(PAGE, &url, &Options::default())));
    }
}
