//! Pure-Rust, non-destructive, zero-copy SFNT (`.ttf` / `.otf`) `name`-table patcher.
//!
//! Guarantees:
//! - Parses and preserves ALL existing `name` records verbatim (including `nameID >= 256`
//!   used by Variable Font `fvar` / `STAT` axes, and Format 1 language-tag records).
//! - Overwrites or inserts ONLY IDs `1, 2, 4, 6, 16, 17` for:
//!     * Platform 3 (Windows), Encoding 1 (Unicode BMP), Language `0x0409` (en-US, UTF-16BE)
//!     * Platform 1 (Macintosh), Encoding 0 (Roman), Language `0` (English, Mac Roman)
//! - Sorts all name records strictly by `(platformID, encodingID, languageID, nameID)`.
//! - Zero-copy slicing for all untouched tables (`glyf`, `CFF`, `GSUB`, `GPOS`, `CBDT`, etc.)
//!   into a single pre-sized output buffer.
//! - Exploits modular 32-bit checksum additivity: reuses stored checksums of untouched tables
//!   and computes `head.checkSumAdjustment = 0xB1B0AFBA - (header_dir_cs + sum(table_cs))`
//!   in O(numTables) time without re-scanning multi-megabyte glyph tables.

use std::collections::BTreeMap;

pub const PLATFORM_MAC: u16 = 1;
pub const ENCODING_MAC_ROMAN: u16 = 0;
pub const LANG_MAC_ENGLISH: u16 = 0;

pub const PLATFORM_WINDOWS: u16 = 3;
pub const ENCODING_WIN_UNICODE_BMP: u16 = 1;
pub const LANG_WIN_EN_US: u16 = 0x0409;

pub const NAME_ID_FAMILY: u16 = 1;
pub const NAME_ID_SUBFAMILY: u16 = 2;
pub const NAME_ID_FULL_NAME: u16 = 4;
pub const NAME_ID_POSTSCRIPT: u16 = 6;
pub const NAME_ID_TYPO_FAMILY: u16 = 16;
pub const NAME_ID_TYPO_SUBFAMILY: u16 = 17;

pub const HEAD_CHECKSUM_MAGIC: u32 = 0xB1B0_AFBA;

/// Target identity strings to write into `name` IDs 1, 2, 4, 6, 16, 17.
#[derive(Debug, Clone)]
pub struct FontIdentity {
    /// ID 1: Legacy Font Family Name (e.g. "Segoe UI" or "Segoe UI Variable")
    pub family: String,
    /// ID 2: Legacy Font Subfamily Name (e.g. "Regular", "Bold", "Italic", "Bold Italic")
    pub subfamily: String,
    /// ID 4: Full Font Name (e.g. "Segoe UI Bold")
    pub full_name: String,
    /// ID 6: PostScript Name (ASCII, no spaces, <= 63 chars, e.g. "SegoeUI-Bold")
    pub postscript_name: String,
    /// ID 16: Typographic Family Name (e.g. "Segoe UI")
    pub typo_family: String,
    /// ID 17: Typographic Subfamily Name (e.g. "Regular", "Semibold", "Light")
    pub typo_subfamily: String,
}

impl FontIdentity {
    pub fn entries(&self) -> [(u16, &str); 6] {
        [
            (NAME_ID_FAMILY, &self.family),
            (NAME_ID_SUBFAMILY, &self.subfamily),
            (NAME_ID_FULL_NAME, &self.full_name),
            (NAME_ID_POSTSCRIPT, &self.postscript_name),
            (NAME_ID_TYPO_FAMILY, &self.typo_family),
            (NAME_ID_TYPO_SUBFAMILY, &self.typo_subfamily),
        ]
    }
}

#[derive(Debug, Clone, Copy)]
struct TableDirEntry {
    tag: [u8; 4],
    checksum: u32,
    offset: usize,
    length: usize,
}

enum TableSlice<'a> {
    Borrowed(&'a [u8]),
    Owned(Vec<u8>),
}

impl<'a> TableSlice<'a> {
    fn as_bytes(&self) -> &[u8] {
        match self {
            TableSlice::Borrowed(b) => b,
            TableSlice::Owned(v) => v.as_slice(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct NameRecordKey {
    pub platform_id: u16,
    pub encoding_id: u16,
    pub language_id: u16,
    pub name_id: u16,
}

#[derive(Debug, Clone)]
pub struct ParsedNameTable {
    pub format: u16,
    pub records: BTreeMap<NameRecordKey, Vec<u8>>,
    pub lang_tags: Vec<Vec<u8>>,
}

/// Patches an SFNT (`.ttf` / `.otf`) byte buffer non-destructively using zero-copy slicing
/// for untouched tables and O(numTables) incremental whole-file checksumming.
pub fn patch_sfnt_name_table(font_bytes: &[u8], identity: &FontIdentity) -> Result<Vec<u8>, String> {
    let (sfnt_version, mut entries) = parse_sfnt_directory(font_bytes)?;

    // OpenType requires table directory sorted ascending by 4-byte tag.
    entries.sort_by_key(|e| e.tag);

    let mut has_name = false;
    let mut has_head = false;
    let mut planned: Vec<([u8; 4], u32, TableSlice<'_>)> = Vec::with_capacity(entries.len());

    let dir_size = 12 + entries.len() * 16;
    let mut total_size = dir_size;

    for entry in &entries {
        let raw_slice = &font_bytes[entry.offset..entry.offset + entry.length];
        if &entry.tag == b"name" {
            has_name = true;
            let mut parsed_name = parse_name_table(raw_slice)?;
            for (name_id, value) in identity.entries() {
                parsed_name.records.insert(
                    NameRecordKey {
                        platform_id: PLATFORM_WINDOWS,
                        encoding_id: ENCODING_WIN_UNICODE_BMP,
                        language_id: LANG_WIN_EN_US,
                        name_id,
                    },
                    encode_utf16_be(value),
                );
                parsed_name.records.insert(
                    NameRecordKey {
                        platform_id: PLATFORM_MAC,
                        encoding_id: ENCODING_MAC_ROMAN,
                        language_id: LANG_MAC_ENGLISH,
                        name_id,
                    },
                    encode_mac_roman(value),
                );
            }
            let new_name = serialize_name_table(&parsed_name)?;
            let cs = calc_table_checksum(&new_name);
            total_size += (new_name.len() + 3) & !3;
            planned.push((entry.tag, cs, TableSlice::Owned(new_name)));
        } else if &entry.tag == b"head" {
            has_head = true;
            if raw_slice.len() < 12 {
                return Err("'head' table is too short (< 12 bytes).".to_string());
            }
            let mut new_head = raw_slice.to_vec();
            // Zero out head.checkSumAdjustment (offset 8..12) before computing head checksum.
            new_head[8..12].copy_from_slice(&[0u8; 4]);
            let cs = calc_table_checksum(&new_head);
            total_size += (new_head.len() + 3) & !3;
            planned.push((entry.tag, cs, TableSlice::Owned(new_head)));
        } else {
            // Untouched table: borrow slice zero-copy and reuse its stored table checksum.
            total_size += (raw_slice.len() + 3) & !3;
            planned.push((entry.tag, entry.checksum, TableSlice::Borrowed(raw_slice)));
        }
    }

    if !has_name {
        return Err("SFNT font is missing required 'name' table.".to_string());
    }
    if !has_head {
        return Err("SFNT font is missing required 'head' table.".to_string());
    }

    let num_tables = u16::try_from(planned.len()).map_err(|_| "Too many SFNT tables.")?;
    let max_pow2 = if num_tables == 0 {
        0
    } else {
        1u16 << (15 - num_tables.leading_zeros())
    };
    let search_range = max_pow2 * 16;
    let entry_selector = if max_pow2 == 0 {
        0
    } else {
        max_pow2.trailing_zeros() as u16
    };
    let range_shift = num_tables * 16 - search_range;

    // Single exact-size allocation for the final patched font file.
    let mut out = Vec::with_capacity(total_size);

    // 1. Offset table (12 bytes)
    out.extend_from_slice(&sfnt_version.to_be_bytes());
    out.extend_from_slice(&num_tables.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());

    // 2. Table directory (16 bytes per table) + O(numTables) checksum accumulation
    let mut current_offset = dir_size;
    let mut head_offset = 0usize;
    let mut table_checksum_sum: u32 = 0;

    for (tag, cs, slice) in &planned {
        let len = slice.as_bytes().len();
        if tag == b"head" {
            head_offset = current_offset;
        }
        out.extend_from_slice(tag);
        out.extend_from_slice(&cs.to_be_bytes());
        out.extend_from_slice(&(current_offset as u32).to_be_bytes());
        out.extend_from_slice(&(len as u32).to_be_bytes());
        table_checksum_sum = table_checksum_sum.wrapping_add(*cs);
        current_offset += (len + 3) & !3;
    }

    // Header + table directory checksum (only 12 + 16*numTables bytes!)
    let header_dir_checksum = calc_table_checksum(&out[..dir_size]);

    // 3. Stream table payloads with 4-byte zero-padding
    for (_, _, slice) in &planned {
        let bytes = slice.as_bytes();
        out.extend_from_slice(bytes);
        let pad = (4 - (bytes.len() % 4)) % 4;
        for _ in 0..pad {
            out.push(0);
        }
    }

    // 4. O(1) final checkSumAdjustment via modular additivity
    let file_checksum = header_dir_checksum.wrapping_add(table_checksum_sum);
    let adjustment = HEAD_CHECKSUM_MAGIC.wrapping_sub(file_checksum);
    let head_adj_offset = head_offset + 8;
    out[head_adj_offset..head_adj_offset + 4].copy_from_slice(&adjustment.to_be_bytes());

    Ok(out)
}

/// Computes the OpenType/TrueType table checksum (wrapping sum of big-endian u32 words,
/// zero-padded to a 4-byte boundary).
pub fn calc_table_checksum(data: &[u8]) -> u32 {
    let mut sum: u32 = 0;
    let mut chunks = data.chunks_exact(4);
    for chunk in &mut chunks {
        let word = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        sum = sum.wrapping_add(word);
    }
    let rem = chunks.remainder();
    if !rem.is_empty() {
        let mut tail = [0u8; 4];
        tail[..rem.len()].copy_from_slice(rem);
        sum = sum.wrapping_add(u32::from_be_bytes(tail));
    }
    sum
}

/// Parses only the SFNT offset table and 16-byte table directory records (zero table copying).
fn parse_sfnt_directory(data: &[u8]) -> Result<(u32, Vec<TableDirEntry>), String> {
    if data.len() < 12 {
        return Err("Font file is too small to contain an SFNT offset table.".to_string());
    }
    let sfnt_version = read_u32_be(data, 0)?;
    if sfnt_version != 0x0001_0000
        && sfnt_version != u32::from_be_bytes(*b"OTTO")
        && sfnt_version != u32::from_be_bytes(*b"true")
    {
        return Err(format!(
            "Unsupported SFNT version tag: 0x{:08X} (expected TrueType or OpenType).",
            sfnt_version
        ));
    }

    let num_tables = read_u16_be(data, 4)? as usize;
    let dir_end = 12usize
        .checked_add(num_tables.checked_mul(16).ok_or("Table count overflow")?)
        .ok_or("Directory size overflow")?;
    if data.len() < dir_end {
        return Err("Font file truncated inside SFNT table directory.".to_string());
    }

    let mut entries = Vec::with_capacity(num_tables);
    for i in 0..num_tables {
        let rec_off = 12 + i * 16;
        let tag = [
            data[rec_off],
            data[rec_off + 1],
            data[rec_off + 2],
            data[rec_off + 3],
        ];
        let checksum = read_u32_be(data, rec_off + 4)?;
        let offset = read_u32_be(data, rec_off + 8)? as usize;
        let length = read_u32_be(data, rec_off + 12)? as usize;
        let end = offset
            .checked_add(length)
            .ok_or_else(|| format!("Table {:?} offset/length overflow.", tag))?;
        if end > data.len() {
            return Err(format!(
                "Table {:?} range {}..{} exceeds font file length {}.",
                String::from_utf8_lossy(&tag),
                offset,
                end,
                data.len()
            ));
        }
        entries.push(TableDirEntry {
            tag,
            checksum,
            offset,
            length,
        });
    }

    Ok((sfnt_version, entries))
}

/// Parses an OpenType `name` table (Format 0 or Format 1), preserving every record verbatim.
pub fn parse_name_table(data: &[u8]) -> Result<ParsedNameTable, String> {
    if data.len() < 6 {
        return Err("'name' table is too short (< 6 bytes).".to_string());
    }
    let format = read_u16_be(data, 0)?;
    if format != 0 && format != 1 {
        return Err(format!("Unsupported 'name' table format: {}", format));
    }
    let count = read_u16_be(data, 2)? as usize;
    let string_offset = read_u16_be(data, 4)? as usize;
    if string_offset > data.len() {
        return Err("'name' table stringOffset exceeds table length.".to_string());
    }

    let records_end = 6 + count * 12;
    if records_end > data.len() {
        return Err("'name' table truncated inside NameRecord array.".to_string());
    }

    let mut records = BTreeMap::new();
    for i in 0..count {
        let off = 6 + i * 12;
        let key = NameRecordKey {
            platform_id: read_u16_be(data, off)?,
            encoding_id: read_u16_be(data, off + 2)?,
            language_id: read_u16_be(data, off + 4)?,
            name_id: read_u16_be(data, off + 6)?,
        };
        let length = read_u16_be(data, off + 8)? as usize;
        let str_rel_off = read_u16_be(data, off + 10)? as usize;
        let start = string_offset
            .checked_add(str_rel_off)
            .ok_or("'name' record string offset overflow")?;
        let end = start
            .checked_add(length)
            .ok_or("'name' record string length overflow")?;
        if end > data.len() {
            return Err(format!(
                "'name' record {:?} string slice {}..{} exceeds table length {}.",
                key,
                start,
                end,
                data.len()
            ));
        }
        records.insert(key, data[start..end].to_vec());
    }

    let mut lang_tags = Vec::new();
    if format == 1 {
        if records_end + 2 > data.len() {
            return Err("'name' format 1 table truncated at langTagCount.".to_string());
        }
        let lang_tag_count = read_u16_be(data, records_end)? as usize;
        let lt_end = records_end + 2 + lang_tag_count * 4;
        if lt_end > data.len() {
            return Err("'name' format 1 table truncated inside LangTagRecords.".to_string());
        }
        for i in 0..lang_tag_count {
            let off = records_end + 2 + i * 4;
            let length = read_u16_be(data, off)? as usize;
            let rel_off = read_u16_be(data, off + 2)? as usize;
            let start = string_offset
                .checked_add(rel_off)
                .ok_or("LangTagRecord offset overflow")?;
            let end = start
                .checked_add(length)
                .ok_or("LangTagRecord length overflow")?;
            if end > data.len() {
                return Err("LangTagRecord string slice exceeds 'name' table length.".to_string());
            }
            lang_tags.push(data[start..end].to_vec());
        }
    }

    Ok(ParsedNameTable {
        format,
        records,
        lang_tags,
    })
}

/// Serializes a `ParsedNameTable` with records strictly sorted by
/// `(platformID, encodingID, languageID, nameID)`.
fn serialize_name_table(table: &ParsedNameTable) -> Result<Vec<u8>, String> {
    let count = table.records.len();
    if count > u16::MAX as usize {
        return Err("Too many 'name' records (> 65535).".to_string());
    }

    let header_and_records_size = 6 + count * 12;
    let lang_tag_section_size = if table.format == 1 {
        2 + table.lang_tags.len() * 4
    } else {
        0
    };
    let string_offset = header_and_records_size + lang_tag_section_size;
    if string_offset > u16::MAX as usize {
        return Err("'name' table stringOffset exceeds u16::MAX.".to_string());
    }

    fn intern<'a>(
        storage: &mut Vec<u8>,
        interned: &mut BTreeMap<&'a [u8], u16>,
        bytes: &'a [u8],
    ) -> Result<(u16, u16), String> {
        let len = u16::try_from(bytes.len())
            .map_err(|_| "'name' string exceeds 65535 bytes.".to_string())?;
        if let Some(&existing_off) = interned.get(bytes) {
            return Ok((len, existing_off));
        }
        let off = u16::try_from(storage.len())
            .map_err(|_| "'name' string storage exceeds 65535 bytes.".to_string())?;
        storage.extend_from_slice(bytes);
        interned.insert(bytes, off);
        Ok((len, off))
    }

    let mut string_storage: Vec<u8> = Vec::new();
    let mut interned: BTreeMap<&[u8], u16> = BTreeMap::new();

    let mut out = Vec::with_capacity(string_offset + 512);
    out.extend_from_slice(&table.format.to_be_bytes());
    out.extend_from_slice(&(count as u16).to_be_bytes());
    out.extend_from_slice(&(string_offset as u16).to_be_bytes());

    for (key, payload) in &table.records {
        let (len, rel_off) = intern(&mut string_storage, &mut interned, payload.as_slice())?;
        out.extend_from_slice(&key.platform_id.to_be_bytes());
        out.extend_from_slice(&key.encoding_id.to_be_bytes());
        out.extend_from_slice(&key.language_id.to_be_bytes());
        out.extend_from_slice(&key.name_id.to_be_bytes());
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&rel_off.to_be_bytes());
    }

    if table.format == 1 {
        let lt_count = u16::try_from(table.lang_tags.len())
            .map_err(|_| "Too many LangTagRecords (> 65535).".to_string())?;
        out.extend_from_slice(&lt_count.to_be_bytes());
        for tag_bytes in &table.lang_tags {
            let (len, rel_off) = intern(&mut string_storage, &mut interned, tag_bytes.as_slice())?;
            out.extend_from_slice(&len.to_be_bytes());
            out.extend_from_slice(&rel_off.to_be_bytes());
        }
    }

    out.extend_from_slice(&string_storage);
    Ok(out)
}

fn encode_utf16_be(s: &str) -> Vec<u8> {
    let mut buf = Vec::with_capacity(s.len() * 2);
    for unit in s.encode_utf16() {
        buf.extend_from_slice(&unit.to_be_bytes());
    }
    buf
}

fn encode_mac_roman(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| if (c as u32) < 0x80 { c as u8 } else { b'?' })
        .collect()
}

fn read_u16_be(data: &[u8], offset: usize) -> Result<u16, String> {
    let slice = data
        .get(offset..offset + 2)
        .ok_or_else(|| format!("Unexpected EOF reading u16 at offset {}", offset))?;
    Ok(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_u32_be(data: &[u8], offset: usize) -> Result<u32, String> {
    let slice = data
        .get(offset..offset + 4)
        .ok_or_else(|| format!("Unexpected EOF reading u32 at offset {}", offset))?;
    Ok(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assemble_synthetic(mut tables: Vec<([u8; 4], Vec<u8>)>) -> Vec<u8> {
        tables.sort_by_key(|t| t.0);
        let num_tables = tables.len() as u16;
        let max_pow2 = 1u16 << (15 - num_tables.leading_zeros());
        let sr = max_pow2 * 16;
        let es = max_pow2.trailing_zeros() as u16;
        let rs = num_tables * 16 - sr;

        let mut out = Vec::new();
        out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        out.extend_from_slice(&num_tables.to_be_bytes());
        out.extend_from_slice(&sr.to_be_bytes());
        out.extend_from_slice(&es.to_be_bytes());
        out.extend_from_slice(&rs.to_be_bytes());

        let mut offset = 12 + tables.len() * 16;
        let mut head_off = 0usize;
        for (tag, data) in &mut tables {
            if tag == b"head" {
                head_off = offset;
                data[8..12].copy_from_slice(&[0u8; 4]);
            }
            let cs = calc_table_checksum(data);
            out.extend_from_slice(tag);
            out.extend_from_slice(&cs.to_be_bytes());
            out.extend_from_slice(&(offset as u32).to_be_bytes());
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            offset += (data.len() + 3) & !3;
        }
        for (_, data) in &tables {
            out.extend_from_slice(data);
            let pad = (4 - (data.len() % 4)) % 4;
            for _ in 0..pad {
                out.push(0);
            }
        }
        let adj = HEAD_CHECKSUM_MAGIC.wrapping_sub(calc_table_checksum(&out));
        out[head_off + 8..head_off + 12].copy_from_slice(&adj.to_be_bytes());
        out
    }

    fn build_synthetic_variable_font() -> Vec<u8> {
        let mut orig_records = BTreeMap::new();
        orig_records.insert(
            NameRecordKey {
                platform_id: PLATFORM_WINDOWS,
                encoding_id: ENCODING_WIN_UNICODE_BMP,
                language_id: LANG_WIN_EN_US,
                name_id: 0,
            },
            encode_utf16_be("Copyright (c) Test Foundry"),
        );

        for (id, text) in [
            (NAME_ID_FAMILY, "Inter Variable"),
            (NAME_ID_SUBFAMILY, "Regular"),
            (NAME_ID_FULL_NAME, "Inter Variable Regular"),
            (NAME_ID_POSTSCRIPT, "InterVariable-Regular"),
        ] {
            orig_records.insert(
                NameRecordKey {
                    platform_id: PLATFORM_WINDOWS,
                    encoding_id: ENCODING_WIN_UNICODE_BMP,
                    language_id: LANG_WIN_EN_US,
                    name_id: id,
                },
                encode_utf16_be(text),
            );
        }

        // Variable Font fvar / STAT axis name records (IDs >= 256)
        orig_records.insert(
            NameRecordKey {
                platform_id: PLATFORM_WINDOWS,
                encoding_id: ENCODING_WIN_UNICODE_BMP,
                language_id: LANG_WIN_EN_US,
                name_id: 256,
            },
            encode_utf16_be("Weight"),
        );
        orig_records.insert(
            NameRecordKey {
                platform_id: PLATFORM_WINDOWS,
                encoding_id: ENCODING_WIN_UNICODE_BMP,
                language_id: LANG_WIN_EN_US,
                name_id: 257,
            },
            encode_utf16_be("Optical size"),
        );
        orig_records.insert(
            NameRecordKey {
                platform_id: PLATFORM_MAC,
                encoding_id: ENCODING_MAC_ROMAN,
                language_id: LANG_MAC_ENGLISH,
                name_id: 256,
            },
            encode_mac_roman("Weight"),
        );

        let name_data = serialize_name_table(&ParsedNameTable {
            format: 0,
            records: orig_records,
            lang_tags: Vec::new(),
        })
        .expect("serialize synthetic name table");

        let mut head_data = vec![0u8; 54];
        head_data[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        head_data[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());

        let fvar_data = vec![0x00, 0x01, 0x00, 0x00, 0x00, 0x10, 0x00, 0x02];
        // Synthetic non-4-byte-aligned `glyf` table to test zero-copy padding & checksum reuse
        let glyf_data: Vec<u8> = (0..4099u32).map(|i| (i % 251) as u8).collect();

        assemble_synthetic(vec![
            (*b"fvar", fvar_data),
            (*b"glyf", glyf_data),
            (*b"head", head_data),
            (*b"name", name_data),
        ])
    }

    fn decode_utf16_be(bytes: &[u8]) -> String {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16(&units).expect("valid UTF-16BE")
    }

    #[test]
    fn preserves_variable_font_records_ge_256() {
        let orig = build_synthetic_variable_font();
        let identity = FontIdentity {
            family: "Segoe UI".to_string(),
            subfamily: "Regular".to_string(),
            full_name: "Segoe UI".to_string(),
            postscript_name: "SegoeUI".to_string(),
            typo_family: "Segoe UI".to_string(),
            typo_subfamily: "Regular".to_string(),
        };

        let patched = patch_sfnt_name_table(&orig, &identity).expect("patch should succeed");
        let (_, entries) = parse_sfnt_directory(&patched).expect("re-parse patched directory");
        let name_entry = entries.iter().find(|e| &e.tag == b"name").unwrap();
        let parsed =
            parse_name_table(&patched[name_entry.offset..name_entry.offset + name_entry.length])
                .expect("re-parse name table");

        let id0 = parsed
            .records
            .get(&NameRecordKey {
                platform_id: PLATFORM_WINDOWS,
                encoding_id: ENCODING_WIN_UNICODE_BMP,
                language_id: LANG_WIN_EN_US,
                name_id: 0,
            })
            .expect("ID 0 preserved");
        assert_eq!(decode_utf16_be(id0), "Copyright (c) Test Foundry");

        let win_256 = parsed
            .records
            .get(&NameRecordKey {
                platform_id: PLATFORM_WINDOWS,
                encoding_id: ENCODING_WIN_UNICODE_BMP,
                language_id: LANG_WIN_EN_US,
                name_id: 256,
            })
            .expect("Win ID 256 preserved");
        assert_eq!(decode_utf16_be(win_256), "Weight");

        let win_257 = parsed
            .records
            .get(&NameRecordKey {
                platform_id: PLATFORM_WINDOWS,
                encoding_id: ENCODING_WIN_UNICODE_BMP,
                language_id: LANG_WIN_EN_US,
                name_id: 257,
            })
            .expect("Win ID 257 preserved");
        assert_eq!(decode_utf16_be(win_257), "Optical size");

        let mac_256 = parsed
            .records
            .get(&NameRecordKey {
                platform_id: PLATFORM_MAC,
                encoding_id: ENCODING_MAC_ROMAN,
                language_id: LANG_MAC_ENGLISH,
                name_id: 256,
            })
            .expect("Mac ID 256 preserved");
        assert_eq!(mac_256, b"Weight");
    }

    #[test]
    fn updates_target_ids_and_sorts_records_strictly() {
        let orig = build_synthetic_variable_font();
        let identity = FontIdentity {
            family: "Segoe UI".to_string(),
            subfamily: "Bold".to_string(),
            full_name: "Segoe UI Bold".to_string(),
            postscript_name: "SegoeUI-Bold".to_string(),
            typo_family: "Segoe UI".to_string(),
            typo_subfamily: "Bold".to_string(),
        };

        let patched = patch_sfnt_name_table(&orig, &identity).expect("patch should succeed");
        let (_, entries) = parse_sfnt_directory(&patched).expect("re-parse patched directory");
        let name_entry = entries.iter().find(|e| &e.tag == b"name").unwrap();
        let name_data = &patched[name_entry.offset..name_entry.offset + name_entry.length];

        let count = read_u16_be(name_data, 2).unwrap() as usize;
        let mut raw_keys = Vec::with_capacity(count);
        for i in 0..count {
            let off = 6 + i * 12;
            raw_keys.push((
                read_u16_be(name_data, off).unwrap(),
                read_u16_be(name_data, off + 2).unwrap(),
                read_u16_be(name_data, off + 4).unwrap(),
                read_u16_be(name_data, off + 6).unwrap(),
            ));
        }
        let mut sorted_keys = raw_keys.clone();
        sorted_keys.sort();
        assert_eq!(raw_keys, sorted_keys);

        let parsed = parse_name_table(name_data).unwrap();
        for (id, expected) in identity.entries() {
            let win_val = parsed
                .records
                .get(&NameRecordKey {
                    platform_id: PLATFORM_WINDOWS,
                    encoding_id: ENCODING_WIN_UNICODE_BMP,
                    language_id: LANG_WIN_EN_US,
                    name_id: id,
                })
                .expect("Windows target ID present");
            assert_eq!(decode_utf16_be(win_val), expected);

            let mac_val = parsed
                .records
                .get(&NameRecordKey {
                    platform_id: PLATFORM_MAC,
                    encoding_id: ENCODING_MAC_ROMAN,
                    language_id: LANG_MAC_ENGLISH,
                    name_id: id,
                })
                .expect("Mac target ID present");
            assert_eq!(mac_val.as_slice(), expected.as_bytes());
        }
    }

    #[test]
    fn checksum_adjustment_and_untouched_glyf_validate_cleanly() {
        let orig = build_synthetic_variable_font();
        let identity = FontIdentity {
            family: "Segoe UI Variable".to_string(),
            subfamily: "Regular".to_string(),
            full_name: "Segoe UI Variable".to_string(),
            postscript_name: "SegoeUIVariable".to_string(),
            typo_family: "Segoe UI Variable".to_string(),
            typo_subfamily: "Regular".to_string(),
        };

        let patched = patch_sfnt_name_table(&orig, &identity).expect("patch should succeed");
        assert_eq!(patched.len() % 4, 0, "SFNT file must be 4-byte aligned");

        // Whole-file checksum including head.checkSumAdjustment MUST equal 0xB1B0AFBA
        assert_eq!(calc_table_checksum(&patched), HEAD_CHECKSUM_MAGIC);

        let (_, entries) = parse_sfnt_directory(&patched).unwrap();
        for entry in &entries {
            assert_eq!(entry.offset % 4, 0, "Table offset must be 4-byte aligned");
            let mut slice = patched[entry.offset..entry.offset + entry.length].to_vec();
            if &entry.tag == b"head" {
                slice[8..12].copy_from_slice(&[0u8; 4]);
            }
            assert_eq!(calc_table_checksum(&slice), entry.checksum);
        }

        // Verify untouched 4,099-byte `glyf` payload matches byte-for-byte
        let glyf = entries.iter().find(|e| &e.tag == b"glyf").unwrap();
        let expected_glyf: Vec<u8> = (0..4099u32).map(|i| (i % 251) as u8).collect();
        assert_eq!(&patched[glyf.offset..glyf.offset + glyf.length], expected_glyf.as_slice());
    }
}
