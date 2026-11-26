//! Minimal xlsx reader: a tiny zip central-directory parser (stored + deflate) and a
//! shared-strings + worksheet walk that renders each sheet as TSV.

use std::collections::HashMap;
use std::io::Read;

use anyhow::{Context, Result, anyhow, bail};

use crate::text::{Xml, XmlIter, decode_entities, xml_attr};

/// Largest single part we will inflate (zip-bomb guard).
const MAX_PART: usize = 64 << 20;

struct Entry {
    method: u16,
    comp: usize,
    uncomp: usize,
    offset: usize,
}

pub(crate) struct Zip<'a> {
    data: &'a [u8],
    entries: HashMap<String, Entry>,
}

fn u16_at(d: &[u8], i: usize) -> Option<u16> {
    d.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
}
fn u32_at(d: &[u8], i: usize) -> Option<u32> {
    d.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

impl<'a> Zip<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Zip<'a>> {
        // End of central directory: last 22..(22+65535) bytes.
        let lo = data.len().saturating_sub(22 + 0xFFFF);
        let eocd = (lo..data.len().saturating_sub(21))
            .rev()
            .find(|&i| u32_at(data, i) == Some(0x0605_4b50))
            .ok_or_else(|| anyhow!("not a zip file"))?;
        let count = u16_at(data, eocd + 10).context("zip eocd")? as usize;
        let mut p = u32_at(data, eocd + 16).context("zip eocd")? as usize;
        let mut entries = HashMap::new();
        for _ in 0..count {
            if u32_at(data, p) != Some(0x0201_4b50) {
                break;
            }
            let method = u16_at(data, p + 10).context("zip cd")?;
            let comp = u32_at(data, p + 20).context("zip cd")? as usize;
            let uncomp = u32_at(data, p + 24).context("zip cd")? as usize;
            let n = u16_at(data, p + 28).context("zip cd")? as usize;
            let e = u16_at(data, p + 30).context("zip cd")? as usize;
            let c = u16_at(data, p + 32).context("zip cd")? as usize;
            let offset = u32_at(data, p + 42).context("zip cd")? as usize;
            let name = data.get(p + 46..p + 46 + n).context("zip name")?;
            entries.insert(String::from_utf8_lossy(name).into_owned(), Entry { method, comp, uncomp, offset });
            p += 46 + n + e + c;
        }
        if entries.is_empty() {
            bail!("empty or unsupported zip");
        }
        Ok(Zip { data, entries })
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(|s| s.as_str())
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>> {
        let e = self.entries.get(name).ok_or_else(|| anyhow!("missing part {name}"))?;
        let d = self.data;
        if u32_at(d, e.offset) != Some(0x0403_4b50) {
            bail!("bad local header for {name}");
        }
        let n = u16_at(d, e.offset + 26).context("zip lh")? as usize;
        let x = u16_at(d, e.offset + 28).context("zip lh")? as usize;
        let start = e.offset + 30 + n + x;
        let raw = d.get(start..start.saturating_add(e.comp)).context("truncated zip part")?;
        let limit = e.uncomp.min(MAX_PART);
        match e.method {
            0 => Ok(raw[..raw.len().min(limit)].to_vec()),
            8 => {
                let mut out = Vec::with_capacity(limit);
                flate2::read::DeflateDecoder::new(raw).take(limit as u64).read_to_end(&mut out)?;
                Ok(out)
            }
            m => bail!("unsupported zip method {m}"),
        }
    }

    pub fn read_string(&self, name: &str) -> Result<String> {
        Ok(String::from_utf8_lossy(&self.read(name)?).into_owned())
    }
}

/// Concatenated `<t>` text inside the current element, until its end tag `until`.
fn collect_text(it: &mut XmlIter<'_>, until: &str) -> String {
    let mut s = String::new();
    let mut in_t = false;
    let mut skip_depth = 0usize; // inside <rPh> (phonetic hints): ignore
    for ev in it.by_ref() {
        match ev {
            Xml::Start { name, empty, .. } => {
                if name == "rPh" && !empty {
                    skip_depth += 1;
                } else if name == "t" && !empty {
                    in_t = true;
                }
            }
            Xml::End { name } => {
                if name == until {
                    break;
                }
                match name {
                    "rPh" => skip_depth = skip_depth.saturating_sub(1),
                    "t" => in_t = false,
                    _ => {}
                }
            }
            Xml::Text(t) if in_t && skip_depth == 0 => s.push_str(&decode_entities(t)),
            Xml::Cdata(t) if in_t && skip_depth == 0 => s.push_str(t),
            _ => {}
        }
    }
    s
}

fn shared_strings(xml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = XmlIter::new(xml);
    while let Some(ev) = it.next() {
        if let Xml::Start { name: "si", empty, .. } = ev {
            out.push(if empty { String::new() } else { collect_text(&mut it, "si") });
        }
    }
    out
}

/// "AB12" → 27 (0-based column).
fn col_index(r: &str) -> Option<usize> {
    let mut n = 0usize;
    let mut any = false;
    for c in r.chars() {
        if c.is_ascii_alphabetic() {
            n = n.checked_mul(26)?.checked_add((c.to_ascii_uppercase() as u8 - b'A') as usize + 1)?;
            any = true;
        } else {
            break;
        }
    }
    (any && n > 0).then(|| n - 1)
}

/// Append sheet rows as TSV to `out`; stop once `out` exceeds `cap` chars (returns false then).
fn sheet_tsv(xml: &str, strings: &[String], out: &mut String, cap: usize) -> bool {
    let mut it = XmlIter::new(xml);
    let mut row: Vec<String> = Vec::new();
    let mut in_row = false;
    while let Some(ev) = it.next() {
        match ev {
            Xml::Start { name: "row", empty, .. } => {
                row.clear();
                in_row = !empty;
            }
            Xml::End { name: "row" } if in_row => {
                in_row = false;
                while row.last().is_some_and(|c| c.is_empty()) {
                    row.pop();
                }
                if !row.is_empty() {
                    out.push_str(&row.join("\t"));
                    out.push('\n');
                    if out.len() > cap {
                        return false;
                    }
                }
            }
            Xml::Start { name: "c", attrs, empty } if in_row => {
                let col = xml_attr(attrs, "r").and_then(|r| col_index(&r)).unwrap_or(row.len());
                let ty = xml_attr(attrs, "t").map(|t| t.into_owned()).unwrap_or_default();
                let mut value = String::new();
                if !empty {
                    let mut in_v = false;
                    while let Some(ev) = it.next() {
                        match ev {
                            Xml::Start { name: "v", empty: false, .. } => in_v = true,
                            Xml::End { name: "v" } => in_v = false,
                            Xml::Start { name: "is", empty: false, .. } => value = collect_text(&mut it, "is"),
                            Xml::Text(t) if in_v => value.push_str(&decode_entities(t)),
                            Xml::End { name: "c" } => break,
                            _ => {}
                        }
                    }
                }
                let value = match ty.as_str() {
                    "s" => value.trim().parse::<usize>().ok().and_then(|i| strings.get(i).cloned()).unwrap_or_default(),
                    "b" => if value.trim() == "1" { "TRUE".into() } else { "FALSE".into() },
                    _ => value,
                };
                let value: String = value.chars().map(|c| if c == '\t' || c == '\n' || c == '\r' { ' ' } else { c }).collect();
                if col > 16_384 {
                    continue;
                }
                if row.len() <= col {
                    row.resize(col + 1, String::new());
                }
                row[col] = value;
            }
            _ => {}
        }
    }
    true
}

/// Sheets in workbook order as (name, part path).
fn sheet_parts(zip: &Zip<'_>) -> Vec<(String, String)> {
    let mut rels: HashMap<String, String> = HashMap::new();
    if let Ok(x) = zip.read_string("xl/_rels/workbook.xml.rels") {
        for ev in XmlIter::new(&x) {
            if let Xml::Start { name: "Relationship", attrs, .. } = ev
                && let (Some(id), Some(target)) = (xml_attr(attrs, "Id"), xml_attr(attrs, "Target"))
            {
                let t = target.trim_start_matches('/');
                let path = if t.starts_with("xl/") { t.to_string() } else { format!("xl/{t}") };
                rels.insert(id.into_owned(), path);
            }
        }
    }
    let mut out = Vec::new();
    if let Ok(x) = zip.read_string("xl/workbook.xml") {
        for ev in XmlIter::new(&x) {
            if let Xml::Start { name: "sheet", attrs, .. } = ev {
                let name = xml_attr(attrs, "name").map(|n| n.into_owned()).unwrap_or_default();
                if xml_attr(attrs, "state").is_some_and(|s| s != "visible") {
                    continue;
                }
                if let Some(path) = xml_attr(attrs, "r:id").and_then(|id| rels.get(id.as_ref()).cloned()) {
                    out.push((name, path));
                }
            }
        }
    }
    if out.is_empty() {
        let mut parts: Vec<&str> =
            zip.names().filter(|n| n.starts_with("xl/worksheets/sheet") && n.ends_with(".xml")).collect();
        parts.sort_by_key(|n| n.trim_start_matches("xl/worksheets/sheet").trim_end_matches(".xml").parse::<u32>().unwrap_or(u32::MAX));
        out = parts.into_iter().enumerate().map(|(i, p)| (format!("Sheet{}", i + 1), p.to_string())).collect();
    }
    out
}

/// Text of an xlsx workbook as "Sheet: name" blocks of TSV. Returns (text, complete).
pub(crate) fn xlsx_text(data: &[u8], cap: usize) -> Result<(String, bool)> {
    let zip = Zip::parse(data)?;
    let strings = zip.read_string("xl/sharedStrings.xml").map(|x| shared_strings(&x)).unwrap_or_default();
    let sheets = sheet_parts(&zip);
    if sheets.is_empty() {
        bail!("no worksheets found");
    }
    let mut out = String::new();
    for (name, part) in &sheets {
        let Ok(xml) = zip.read_string(part) else { continue };
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("Sheet: {name}\n"));
        if !sheet_tsv(&xml, &strings, &mut out, cap) {
            return Ok((out, false));
        }
    }
    Ok((out, true))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }

    /// Build a stored (method 0) zip in memory — enough for tests (and valid for other readers).
    pub fn make_zip(files: &[(&str, &str)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for (name, body) in files {
            let off = out.len() as u32;
            let crc = crc32(body.as_bytes());
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(body.as_bytes());
            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&(body.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(body.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
            cd.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            cd.extend_from_slice(&off.to_le_bytes());
            cd.extend_from_slice(name.as_bytes());
        }
        let cd_off = out.len() as u32;
        out.extend_from_slice(&cd);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&[0, 0, 0, 0]);
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(cd.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out
    }

    pub fn sample_xlsx() -> Vec<u8> {
        make_zip(&[
            ("xl/workbook.xml", r#"<workbook xmlns:r="x"><sheets><sheet name="Budget" sheetId="1" r:id="rId1"/><sheet name="Hidden" sheetId="2" state="hidden" r:id="rId2"/></sheets></workbook>"#),
            ("xl/_rels/workbook.xml.rels", r#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Target="/xl/worksheets/sheet2.xml"/></Relationships>"#),
            ("xl/sharedStrings.xml", r#"<sst><si><t>Item</t></si><si><r><t>Co</t></r><r><t xml:space="preserve">st &amp; tax</t></r><rPh><t>ignored</t></rPh></si><si><t>Rent</t></si></sst>"#),
            ("xl/worksheets/sheet1.xml", r#"<worksheet><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row><row r="2"><c r="A2" t="s"><v>2</v></c><c r="C2"><f>1+1</f><v>1200.5</v></c></row><row r="3"><c r="B3" t="inlineStr"><is><t>note</t></is></c><c r="D3" t="b"><v>1</v></c></row></sheetData></worksheet>"#),
            ("xl/worksheets/sheet2.xml", r#"<worksheet><sheetData><row r="1"><c r="A1" t="str"><v>secret</v></c></row></sheetData></worksheet>"#),
        ])
    }

    #[test]
    fn reads_xlsx_as_tsv() {
        let data = sample_xlsx();
        let (text, complete) = xlsx_text(&data, 10_000).unwrap();
        assert!(complete);
        assert_eq!(text, "Sheet: Budget\nItem\tCost & tax\nRent\t\t1200.5\n\tnote\t\tTRUE\n");
    }

    #[test]
    fn xlsx_cap_stops_early() {
        let data = sample_xlsx();
        let (_, complete) = xlsx_text(&data, 5).unwrap();
        assert!(!complete);
    }

    #[test]
    fn deflate_part() {
        use std::io::Write;
        let body = "hello deflate ".repeat(50);
        let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(body.as_bytes()).unwrap();
        let comp = enc.finish().unwrap();
        // Hand-build a one-entry zip with method 8.
        let name = "a.txt";
        let mut z = Vec::new();
        z.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        z.extend_from_slice(&[20, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        z.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        z.extend_from_slice(&(body.len() as u32).to_le_bytes());
        z.extend_from_slice(&(name.len() as u16).to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(name.as_bytes());
        z.extend_from_slice(&comp);
        let cd_off = z.len() as u32;
        let mut cd = Vec::new();
        cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        cd.extend_from_slice(&[20, 0, 20, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        cd.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(body.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
        cd.extend_from_slice(&[0; 12]);
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(name.as_bytes());
        z.extend_from_slice(&cd);
        z.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        z.extend_from_slice(&[0, 0, 0, 0, 1, 0, 1, 0]);
        z.extend_from_slice(&(cd.len() as u32).to_le_bytes());
        z.extend_from_slice(&cd_off.to_le_bytes());
        z.extend_from_slice(&[0, 0]);
        let zip = Zip::parse(&z).unwrap();
        assert_eq!(zip.read_string("a.txt").unwrap(), body);
    }

    #[test]
    fn garbage_is_an_error_not_a_panic() {
        assert!(xlsx_text(b"PK\x05\x06garbage", 100).is_err());
        assert!(xlsx_text(&[], 100).is_err());
        assert!(Zip::parse(&[0u8; 30]).is_err());
    }

    #[test]
    fn columns() {
        assert_eq!(col_index("A1"), Some(0));
        assert_eq!(col_index("Z9"), Some(25));
        assert_eq!(col_index("AB12"), Some(27));
        assert_eq!(col_index("12"), None);
    }
}
