use crate::config::SmbiosIdentity;
use crate::plist::patch_opencore_plist;
use std::io::{self, Read, Seek, SeekFrom, Write};

/// EFI System Partition GPT type GUID (C12A7328-F81F-11D2-BA4B-00A0C93EC93B) in mixed-endian GPT layout.
const EFI_SYSTEM_PART_GUID: [u8; 16] = [
    0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9, 0x3b,
];

/// Finds the byte offset and length of the first GPT EFI System Partition in a raw disk image.
pub fn find_efi_partition<R: Read + Seek>(mut reader: R) -> io::Result<(u64, u64)> {
    // GPT header lives at LBA 1 (byte 512)
    reader.seek(SeekFrom::Start(512))?;
    let mut hdr = [0u8; 92];
    reader.read_exact(&mut hdr)?;
    if &hdr[0..8] != b"EFI PART" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "missing GPT signature 'EFI PART' at LBA 1",
        ));
    }

    let entries_lba = u64::from_le_bytes(hdr[72..80].try_into().unwrap());
    let num_entries = u32::from_le_bytes(hdr[80..84].try_into().unwrap());
    let entry_size = u32::from_le_bytes(hdr[84..88].try_into().unwrap());
    if entry_size < 128 || num_entries == 0 || num_entries > 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid GPT partition table geometry",
        ));
    }

    reader.seek(SeekFrom::Start(entries_lba * 512))?;
    let mut entry = vec![0u8; entry_size as usize];
    for _ in 0..num_entries {
        reader.read_exact(&mut entry)?;
        if entry[0..16] == EFI_SYSTEM_PART_GUID {
            let first_lba = u64::from_le_bytes(entry[32..40].try_into().unwrap());
            let last_lba = u64::from_le_bytes(entry[40..48].try_into().unwrap());
            if last_lba >= first_lba {
                let offset = first_lba * 512;
                let len = (last_lba - first_lba + 1) * 512;
                return Ok((offset, len));
            }
        }
    }

    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "no EFI System Partition found in GPT",
    ))
}

/// Bounded sub-slice wrapper over any Read+Write+Seek stream so `fatfs` operates directly
/// on the EFI partition inside a GPT raw disk image without copying the image.
struct PartitionSlice<S> {
    inner: S,
    start: u64,
    len: u64,
    pos: u64,
}

impl<S: Read + Write + Seek> PartitionSlice<S> {
    fn new(mut inner: S, start: u64, len: u64) -> io::Result<Self> {
        inner.seek(SeekFrom::Start(start))?;
        Ok(Self {
            inner,
            start,
            len,
            pos: 0,
        })
    }
}

impl<S: Read + Seek> Read for PartitionSlice<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let remaining = self.len.saturating_sub(self.pos) as usize;
        if remaining == 0 {
            return Ok(0);
        }
        let max = buf.len().min(remaining);
        let n = self.inner.read(&mut buf[..max])?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl<S: Write + Seek> Write for PartitionSlice<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let remaining = self.len.saturating_sub(self.pos) as usize;
        if remaining == 0 {
            return Ok(0);
        }
        let max = buf.len().min(remaining);
        let n = self.inner.write(&buf[..max])?;
        self.pos += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl<S: Seek> Seek for PartitionSlice<S> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let target: i128 = match pos {
            SeekFrom::Start(n) => n as i128,
            SeekFrom::End(d) => self.len as i128 + d as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
        };
        if target < 0 || target > self.len as i128 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek outside EFI partition bounds",
            ));
        }
        self.pos = target as u64;
        self.inner.seek(SeekFrom::Start(self.start + self.pos))?;
        Ok(self.pos)
    }
}

/// Reads `/EFI/OC/config.plist` from a raw GPT OpenCore image, patches SMBIOS values,
/// and writes it back in-place using pure-Rust FAT32 (`fatfs`).
pub fn patch_opencore_raw_image<S: Read + Write + Seek>(
    mut stream: S,
    smbios: &SmbiosIdentity,
    resolution: &str,
) -> Result<(), String> {
    let (offset, len) = find_efi_partition(&mut stream)
        .map_err(|e| format!("failed to locate EFI partition: {e}"))?;
    let slice = PartitionSlice::new(stream, offset, len)
        .map_err(|e| format!("failed to open EFI partition slice: {e}"))?;
    let fs = fatfs::FileSystem::new(slice, fatfs::FsOptions::new())
        .map_err(|e| format!("failed to mount FAT32 EFI filesystem: {e}"))?;

    {
        let root = fs.root_dir();
        let oc_dir = root
            .open_dir("EFI/OC")
            .map_err(|e| format!("failed to open EFI/OC directory: {e}"))?;

        let mut original = String::new();
        {
            let mut f = oc_dir
                .open_file("config.plist")
                .map_err(|e| format!("failed to open EFI/OC/config.plist: {e}"))?;
            f.read_to_string(&mut original)
                .map_err(|e| format!("failed to read config.plist: {e}"))?;
        }

        let patched = patch_opencore_plist(&original, smbios, resolution)?;

        {
            let mut f = oc_dir
                .create_file("config.plist")
                .map_err(|e| format!("failed to open config.plist for writing: {e}"))?;
            f.truncate()
                .map_err(|e| format!("failed to truncate config.plist: {e}"))?;
            f.write_all(patched.as_bytes())
                .map_err(|e| format!("failed to write patched config.plist: {e}"))?;
            f.flush()
                .map_err(|e| format!("failed to flush config.plist: {e}"))?;
        }
    }

    fs.unmount()
        .map_err(|e| format!("failed to unmount FAT32 EFI filesystem: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn locates_and_patches_in_memory_gpt_fat32_image() {
        // Build a tiny 2 MiB raw image: GPT header at LBA 1, entries at LBA 2, FAT partition at LBA 64..4095
        let total_size = 2 * 1024 * 1024usize;
        let mut disk = vec![0u8; total_size];

        // GPT header at LBA 1
        let hdr = &mut disk[512..512 + 92];
        hdr[0..8].copy_from_slice(b"EFI PART");
        hdr[72..80].copy_from_slice(&2u64.to_le_bytes());
        hdr[80..84].copy_from_slice(&4u32.to_le_bytes());
        hdr[84..88].copy_from_slice(&128u32.to_le_bytes());

        // Partition 1 entry at LBA 2: EFI System Partition, LBA 64..4095
        let entry = &mut disk[1024..1024 + 128];
        entry[0..16].copy_from_slice(&EFI_SYSTEM_PART_GUID);
        entry[32..40].copy_from_slice(&64u64.to_le_bytes());
        entry[40..48].copy_from_slice(&4095u64.to_le_bytes());

        let part_offset = 64 * 512;
        let part_len = (4095 - 64 + 1) * 512;

        // Format partition slice as FAT
        {
            let mut slice = Cursor::new(&mut disk[part_offset..part_offset + part_len]);
            fatfs::format_volume(&mut slice, fatfs::FormatVolumeOptions::new()).unwrap();
            slice.seek(SeekFrom::Start(0)).unwrap();
            let fs = fatfs::FileSystem::new(slice, fatfs::FsOptions::new()).unwrap();
            let root = fs.root_dir();
            let efi = root.create_dir("EFI").unwrap();
            let oc = efi.create_dir("OC").unwrap();
            let mut cfg = oc.create_file("config.plist").unwrap();
            cfg.write_all(
                br#"<plist><dict><key>PlatformInfo</key><dict><key>Generic</key><dict>
<key>MLB</key><string>M000</string>
<key>ROM</key><data>ESIzRFVm</data>
<key>SystemProductName</key><string>iMac19,1</string>
<key>SystemSerialNumber</key><string>W000</string>
<key>SystemUUID</key><string>0000</string>
</dict></dict></dict></plist>"#,
            )
            .unwrap();
        }

        let smbios = SmbiosIdentity {
            product_name: "iMac19,1".into(),
            serial: "C02YR0A9JV3Q".into(),
            mlb: "C02921108QXLNV9A8".into(),
            uuid: "A7422431-7DA8-417E-907F-86AC76DE6291".into(),
            mac_address: "3c:22:fb:f6:3c:b1".into(),
        };

        patch_opencore_raw_image(Cursor::new(&mut disk), &smbios, "1920x1200").unwrap();

        // Verify read-back
        let slice = Cursor::new(&mut disk[part_offset..part_offset + part_len]);
        let fs = fatfs::FileSystem::new(slice, fatfs::FsOptions::new()).unwrap();
        let mut s = String::new();
        fs.root_dir()
            .open_file("EFI/OC/config.plist")
            .unwrap()
            .read_to_string(&mut s)
            .unwrap();
        assert!(s.contains("C02YR0A9JV3Q"));
        assert!(s.contains("PCL79jyx"));
    }
}
