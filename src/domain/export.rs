use std::io::{Cursor, Write};

use zip::{ZipWriter, write::SimpleFileOptions};

use crate::domain::content::{Block, html_escape, strip_html};

pub fn export_filename(title: Option<&str>, fallback: &str) -> String {
    let raw = title.unwrap_or("").trim();
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control()
            {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        fallback.to_string()
    } else {
        cleaned.chars().take(120).collect()
    }
}

pub fn to_markdown(title: Option<&str>, blocks: &[Block]) -> String {
    let mut out = String::new();
    if let Some(t) = title
        && !t.trim().is_empty()
    {
        out.push_str("# ");
        out.push_str(t.trim());
        out.push_str("\n\n");
    }

    let mut num_counter = 0usize;
    for b in blocks {
        if b.kind != "numbered" {
            num_counter = 0;
        }
        let text = inline_html_to_markdown(&b.html);
        match b.kind.as_str() {
            "h1" => {
                out.push_str("# ");
                out.push_str(&text);
                out.push_str("\n\n");
            }
            "h2" => {
                out.push_str("## ");
                out.push_str(&text);
                out.push_str("\n\n");
            }
            "h3" => {
                out.push_str("### ");
                out.push_str(&text);
                out.push_str("\n\n");
            }
            "bullet" => {
                out.push_str("- ");
                out.push_str(&text);
                out.push('\n');
            }
            "numbered" => {
                num_counter += 1;
                out.push_str(&format!("{num_counter}. {text}\n"));
            }
            "check" => {
                let mark = if b.checked { "x" } else { " " };
                out.push_str(&format!("- [{mark}] {text}\n"));
            }
            "quote" => {
                out.push_str("> ");
                out.push_str(&text);
                out.push_str("\n\n");
            }
            "code" => {
                out.push_str("```\n");
                out.push_str(&strip_html(&b.html));
                out.push_str("\n```\n\n");
            }
            "hr" => {
                out.push_str("---\n\n");
            }
            "image" => {
                if let Some(url) = &b.url {
                    let alt = b.caption.as_deref().unwrap_or("");
                    out.push_str(&format!("![{alt}]({url})\n\n"));
                }
            }
            _ => {
                if !text.trim().is_empty() {
                    out.push_str(&text);
                    out.push_str("\n\n");
                }
            }
        }
    }
    out.trim_end().to_string() + "\n"
}

pub fn to_typst(title: Option<&str>, blocks: &[Block], lang: &str) -> String {
    let mut out = String::new();
    let lang_code = if lang.starts_with("en") { "en" } else { "fr" };
    out.push_str(&format!(
        "#set text(lang: \"{lang_code}\", size: 11pt)\n#set page(margin: 2cm)\n\n"
    ));
    if let Some(t) = title
        && !t.trim().is_empty()
    {
        out.push_str(&format!("= {}\n\n", typst_escape(t.trim())));
    }

    for b in blocks {
        let plain = typst_escape(&strip_html(&b.html));
        match b.kind.as_str() {
            "h1" => out.push_str(&format!("= {plain}\n\n")),
            "h2" => out.push_str(&format!("== {plain}\n\n")),
            "h3" => out.push_str(&format!("=== {plain}\n\n")),
            "bullet" => out.push_str(&format!("- {plain}\n")),
            "numbered" => out.push_str(&format!("+ {plain}\n")),
            "check" => {
                let mark = if b.checked { "[x]" } else { "[ ]" };
                out.push_str(&format!("- {mark} {plain}\n"));
            }
            "quote" => out.push_str(&format!("#quote[{plain}]\n\n")),
            "code" => {
                out.push_str("```\n");
                out.push_str(&strip_html(&b.html));
                out.push_str("\n```\n\n");
            }
            "hr" => out.push_str("#line(length: 100%)\n\n"),
            "image" => {
                if let Some(cap) = &b.caption {
                    out.push_str(&format!("_Image: {}_\n\n", typst_escape(cap)));
                }
            }
            _ => {
                if !plain.trim().is_empty() {
                    out.push_str(&plain);
                    out.push_str("\n\n");
                }
            }
        }
    }
    out
}

/// Generates a clean, valid OOXML `.docx` document directly on the server (no browser XL bundle).
pub fn to_docx(title: Option<&str>, blocks: &[Block]) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    let mut zip = ZipWriter::new(&mut buf);
    let opts = SimpleFileOptions::default();

    let _ = zip.start_file("[Content_Types].xml", opts);
    let _ = zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#,
    );

    let _ = zip.start_file("_rels/.rels", opts);
    let _ = zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#,
    );

    let mut body_xml = String::new();
    if let Some(t) = title
        && !t.trim().is_empty()
    {
        body_xml.push_str(&docx_paragraph(t.trim(), Some(36), true));
    }

    for b in blocks {
        let plain = strip_html(&b.html);
        match b.kind.as_str() {
            "h1" => body_xml.push_str(&docx_paragraph(&plain, Some(32), true)),
            "h2" => body_xml.push_str(&docx_paragraph(&plain, Some(28), true)),
            "h3" => body_xml.push_str(&docx_paragraph(&plain, Some(24), true)),
            "bullet" => body_xml.push_str(&docx_paragraph(&format!("• {plain}"), None, false)),
            "numbered" => body_xml.push_str(&docx_paragraph(&format!("– {plain}"), None, false)),
            "check" => {
                let prefix = if b.checked { "☑ " } else { "☐ " };
                body_xml.push_str(&docx_paragraph(&format!("{prefix}{plain}"), None, false));
            }
            "quote" => body_xml.push_str(&docx_paragraph(&format!("“{plain}”"), None, false)),
            "hr" => body_xml.push_str(&docx_paragraph("────────────────────", None, false)),
            _ => body_xml.push_str(&docx_paragraph(&plain, None, false)),
        }
    }

    let doc_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>{body_xml}<w:sectPr/></w:body>
</w:document>"#
    );

    let _ = zip.start_file("word/document.xml", opts);
    let _ = zip.write_all(doc_xml.as_bytes());
    let _ = zip.finish();
    buf.into_inner()
}

fn docx_paragraph(text: &str, size_half_pt: Option<u32>, bold: bool) -> String {
    let mut rpr = String::new();
    if bold {
        rpr.push_str("<w:b/>");
    }
    if let Some(sz) = size_half_pt {
        rpr.push_str(&format!("<w:sz w:val=\"{sz}\"/>"));
    }
    let rpr_tag = if rpr.is_empty() {
        String::new()
    } else {
        format!("<w:rPr>{rpr}</w:rPr>")
    };
    format!(
        "<w:p><w:r>{rpr_tag}<w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>",
        html_escape(text)
    )
}

/// Generates a clean PDF. Uses `typst` CLI if installed on PATH, otherwise falls back
/// to a built-in pure-Rust PDF 1.4 writer so PDF export works everywhere out of the box.
pub fn to_pdf(title: Option<&str>, blocks: &[Block], lang: &str) -> Vec<u8> {
    if let Some(bytes) = try_typst_cli_pdf(title, blocks, lang) {
        return bytes;
    }
    build_fallback_pdf(title, blocks)
}

fn try_typst_cli_pdf(title: Option<&str>, blocks: &[Block], lang: &str) -> Option<Vec<u8>> {
    let markup = to_typst(title, blocks, lang);
    let mut child = std::process::Command::new("typst")
        .args(["compile", "-", "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    child.stdin.as_mut()?.write_all(markup.as_bytes()).ok()?;
    let output = child.wait_with_output().ok()?;
    if output.status.success() && output.stdout.starts_with(b"%PDF") {
        Some(output.stdout)
    } else {
        None
    }
}

/// Pure-Rust multi-page PDF 1.4 writer with Helvetica + WinAnsi latin encoding.
fn build_fallback_pdf(title: Option<&str>, blocks: &[Block]) -> Vec<u8> {
    let mut lines: Vec<(f32, bool, String)> = Vec::new();
    if let Some(t) = title
        && !t.trim().is_empty()
    {
        for w in wrap_text(t.trim(), 48) {
            lines.push((18.0, true, w));
        }
        lines.push((8.0, false, String::new()));
    }

    for b in blocks {
        let plain = strip_html(&b.html);
        match b.kind.as_str() {
            "h1" => {
                lines.push((6.0, false, String::new()));
                for w in wrap_text(&plain, 56) {
                    lines.push((15.0, true, w));
                }
            }
            "h2" => {
                lines.push((4.0, false, String::new()));
                for w in wrap_text(&plain, 64) {
                    lines.push((13.0, true, w));
                }
            }
            "h3" => {
                for w in wrap_text(&plain, 72) {
                    lines.push((11.5, true, w));
                }
            }
            "bullet" => {
                for (i, w) in wrap_text(&plain, 76).into_iter().enumerate() {
                    let prefix = if i == 0 { "• " } else { "  " };
                    lines.push((10.5, false, format!("{prefix}{w}")));
                }
            }
            "numbered" => {
                for (i, w) in wrap_text(&plain, 76).into_iter().enumerate() {
                    let prefix = if i == 0 { "- " } else { "  " };
                    lines.push((10.5, false, format!("{prefix}{w}")));
                }
            }
            "check" => {
                let mark = if b.checked { "[x] " } else { "[ ] " };
                for (i, w) in wrap_text(&plain, 74).into_iter().enumerate() {
                    let prefix = if i == 0 { mark } else { "    " };
                    lines.push((10.5, false, format!("{prefix}{w}")));
                }
            }
            "hr" => {
                lines.push((10.0, false, "------------------------------------------------------------".to_string()));
            }
            _ => {
                if plain.trim().is_empty() {
                    lines.push((8.0, false, String::new()));
                } else {
                    for w in wrap_text(&plain, 80) {
                        lines.push((10.5, false, w));
                    }
                    lines.push((5.0, false, String::new()));
                }
            }
        }
    }

    // Split lines across A4 pages (595 x 842 pt, 54 pt margins)
    let mut pages_streams: Vec<String> = Vec::new();
    let mut stream = String::new();
    let mut y: f32 = 780.0;

    for (size, bold, text) in lines {
        let leading = (size * 1.45).max(10.0);
        if y - leading < 56.0 {
            pages_streams.push(std::mem::take(&mut stream));
            y = 780.0;
        }
        if !text.is_empty() {
            let font = if bold { "/F2" } else { "/F1" };
            let escaped = pdf_escape_winansi(&text);
            stream.push_str(&format!(
                "BT {font} {size:.1} Tf 54 {y:.1} Td ({escaped}) Tj ET\n"
            ));
        }
        y -= leading;
    }
    pages_streams.push(stream);

    // Assemble PDF objects
    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets: Vec<usize> = vec![0]; // 1-indexed object table

    let page_count = pages_streams.len();
    // Object 1: Catalog, Object 2: Pages, Object 3: Helvetica, Object 4: Helvetica-Bold
    // Objects 5..(5+page_count): Page objects, followed by Content stream objects
    let first_page_id = 5;
    let first_stream_id = first_page_id + page_count;

    let kids: String = (0..page_count)
        .map(|i| format!("{} 0 R", first_page_id + i))
        .collect::<Vec<_>>()
        .join(" ");

    let mut write_obj = |body: &[u8]| {
        offsets.push(pdf.len());
        let id = offsets.len() - 1;
        pdf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    };

    write_obj(b"<< /Type /Catalog /Pages 2 0 R >>");
    write_obj(format!("<< /Type /Pages /Kids [ {kids} ] /Count {page_count} >>").as_bytes());
    write_obj(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>");
    write_obj(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>");

    for i in 0..page_count {
        let stream_id = first_stream_id + i;
        write_obj(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents {stream_id} 0 R >>"
            )
            .as_bytes(),
        );
    }

    for s in &pages_streams {
        let bytes = s.as_bytes();
        let mut obj = format!("<< /Length {} >>\nstream\n", bytes.len()).into_bytes();
        obj.extend_from_slice(bytes);
        obj.extend_from_slice(b"endstream");
        write_obj(&obj);
    }

    let xref_offset = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", offsets.len()).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for off in &offsets[1..] {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            offsets.len()
        )
        .as_bytes(),
    );
    pdf
}

fn wrap_text(s: &str, max_chars: usize) -> Vec<String> {
    let mut result = Vec::new();
    for raw_line in s.lines() {
        let mut line = String::new();
        for word in raw_line.split_whitespace() {
            if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > max_chars {
                result.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        result.push(line);
    }
    if result.is_empty() {
        result.push(String::new());
    }
    result
}

fn pdf_escape_winansi(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        let code = ch as u32;
        match ch {
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            '\\' => out.push_str("\\\\"),
            '•' => out.push_str("\\225"),
            '–' | '—' => out.push('-'),
            '’' | '‘' => out.push('\''),
            '“' | '”' => out.push('"'),
            'œ' => out.push_str("oe"),
            'Œ' => out.push_str("OE"),
            '€' => out.push_str("EUR"),
            _ if (32..=126).contains(&code) => out.push(ch),
            _ if (160..=255).contains(&code) => out.push_str(&format!("\\{:03o}", code)),
            _ => out.push(' '),
        }
    }
    out
}

fn typst_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '#' | '*' | '_' | '`' | '<' | '>' | '@' | '$' | '\\' | '[' | ']') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn inline_html_to_markdown(html: &str) -> String {
    let s = html
        .replace("<strong>", "**")
        .replace("</strong>", "**")
        .replace("<b>", "**")
        .replace("</b>", "**")
        .replace("<em>", "*")
        .replace("</em>", "*")
        .replace("<i>", "*")
        .replace("</i>", "*")
        .replace("<s>", "~~")
        .replace("</s>", "~~")
        .replace("<del>", "~~")
        .replace("</del>", "~~")
        .replace("<code>", "`")
        .replace("</code>", "`")
        .replace("<br>", "  \n")
        .replace("<br/>", "  \n");
    strip_html(&s)
}
