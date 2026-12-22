use crc32fast::Hasher;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

pub struct ZipEntry {
    pub name: String,
    pub data: Vec<u8>,
    pub executable: bool,
    pub directory: bool,
}

fn put_u16(output: &mut Vec<u8>, value: u16) {
    output.extend_from_slice(&value.to_le_bytes());
}

fn put_u32(output: &mut Vec<u8>, value: u32) {
    output.extend_from_slice(&value.to_le_bytes());
}

pub fn write_zip(path: &Path, entries: &[ZipEntry]) -> Result<(), String> {
    if entries.len() > 65_535 {
        return Err("ZIP 条目超过 65535 个上限".to_string());
    }
    let file = File::create(path).map_err(|error| format!("创建 ZIP {} 失败: {error}", path.display()))?;
    let mut writer = BufWriter::new(file);
    let mut central = Vec::new();
    let mut offset = 0u32;
    let dos_time = 0u16;
    let dos_date = ((2026 - 1980) << 9) | (1 << 5) | 1;
    for entry in entries {
        let name = if entry.directory && !entry.name.ends_with('/') {
            format!("{}/", entry.name)
        } else {
            entry.name.clone()
        };
        let name_bytes = name.as_bytes();
        if name_bytes.len() > u16::MAX as usize {
            return Err(format!("ZIP 文件名过长: {name}"));
        }
        let mut crc = 0u32;
        let mut uncompressed = 0u32;
        let mut method = 0u16;
        let mut payload = Vec::new();
        if !entry.directory {
            let mut hasher = Hasher::new();
            hasher.update(&entry.data);
            crc = hasher.finalize();
            uncompressed = entry.data.len() as u32;
            if entry.data.is_empty() {
                payload = Vec::new();
            } else {
                let mut encoder = DeflateEncoder::new(Vec::new(), Compression::new(6));
                encoder
                    .write_all(&entry.data)
                    .map_err(|error| format!("压缩 {name} 失败: {error}"))?;
                let compressed = encoder
                    .finish()
                    .map_err(|error| format!("压缩 {name} 失败: {error}"))?;
                if compressed.len() < entry.data.len() {
                    method = 8;
                    payload = compressed;
                } else {
                    payload = entry.data.clone();
                }
            }
        }
        if payload.len() > u32::MAX as usize {
            return Err(format!("ZIP 文件过大: {name}"));
        }
        let compressed_len = payload.len() as u32;
        let mut local = Vec::with_capacity(30 + name_bytes.len() + payload.len());
        put_u32(&mut local, 0x0403_4b50);
        put_u16(&mut local, 20);
        put_u16(&mut local, 0x0800);
        put_u16(&mut local, method);
        put_u16(&mut local, dos_time);
        put_u16(&mut local, dos_date);
        put_u32(&mut local, crc);
        put_u32(&mut local, compressed_len);
        put_u32(&mut local, uncompressed);
        put_u16(&mut local, name_bytes.len() as u16);
        put_u16(&mut local, 0);
        local.extend_from_slice(name_bytes);
        local.extend_from_slice(&payload);
        writer
            .write_all(&local)
            .map_err(|error| format!("写入 ZIP {} 失败: {error}", path.display()))?;
        let external_attr = if entry.directory {
            (0o040755u32 << 16) | 0x10
        } else if entry.executable {
            0o100755u32 << 16
        } else {
            0o100644u32 << 16
        };
        put_u32(&mut central, 0x0201_4b50);
        put_u16(&mut central, (3 << 8) | 20);
        put_u16(&mut central, 20);
        put_u16(&mut central, 0x0800);
        put_u16(&mut central, method);
        put_u16(&mut central, dos_time);
        put_u16(&mut central, dos_date);
        put_u32(&mut central, crc);
        put_u32(&mut central, compressed_len);
        put_u32(&mut central, uncompressed);
        put_u16(&mut central, name_bytes.len() as u16);
        put_u16(&mut central, 0);
        put_u16(&mut central, 0);
        put_u16(&mut central, 0);
        put_u16(&mut central, 0);
        put_u32(&mut central, external_attr);
        put_u32(&mut central, offset);
        central.extend_from_slice(name_bytes);
        offset = offset
            .checked_add(30 + name_bytes.len() as u32 + compressed_len)
            .ok_or_else(|| "ZIP 偏移溢出".to_string())?;
    }
    let central_offset = offset;
    let central_size = central.len() as u32;
    writer
        .write_all(&central)
        .map_err(|error| format!("写入 ZIP 目录失败: {error}"))?;
    let mut end = Vec::new();
    put_u32(&mut end, 0x0605_4b50);
    put_u16(&mut end, 0);
    put_u16(&mut end, 0);
    put_u16(&mut end, entries.len() as u16);
    put_u16(&mut end, entries.len() as u16);
    put_u32(&mut end, central_size);
    put_u32(&mut end, central_offset);
    put_u16(&mut end, 0);
    writer
        .write_all(&end)
        .map_err(|error| format!("写入 ZIP 结束记录失败: {error}"))?;
    writer
        .flush()
        .map_err(|error| format!("刷新 ZIP {} 失败: {error}", path.display()))?;
    Ok(())
}
