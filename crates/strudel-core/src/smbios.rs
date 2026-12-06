use crate::config::SmbiosIdentity;

/// Apple Base-34 alphabet (excludes ambiguous characters I, O, B, E, S, U, Z in serials/MLB).
/// Matches OpenCorePkg macserial base34 table.
const BASE34: &[u8; 34] = b"0123456789ABCDEFGHJKLMNPQRSTUVWXYZ";
const YEAR_CODES: &[u8] = b"CDFGHJKLMNPQRSTVWXYZ";
const WEEK_CODES: &[u8] = b"123456789CDFGHJKLMNPQRSTVWXYZ";

#[derive(Debug, Clone, Copy)]
pub struct MacModelSpec {
    pub product_name: &'static str,
    pub serial_model_code: &'static str,
    pub mlb_eee_code: &'static str,
    pub year_index: usize,
}

pub const IMAC_19_1: MacModelSpec = MacModelSpec {
    product_name: "iMac19,1",
    serial_model_code: "JV3Q",
    mlb_eee_code: "LNV9",
    year_index: 18, // 2019 ('Y')
};

pub const IMAC_PRO_1_1: MacModelSpec = MacModelSpec {
    product_name: "iMacPro1,1",
    serial_model_code: "HX87",
    mlb_eee_code: "K7G9",
    year_index: 16, // 2018 ('W')
};

/// Minimal deterministic PRNG (SplitMix64) so SMBIOS generation needs zero external RNG crates
/// and tests are 100% deterministic.
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }

    fn next_range(&mut self, upper: usize) -> usize {
        (self.next_u64() as usize) % upper
    }
}

pub fn generate_smbios(spec: MacModelSpec, seed: u64) -> SmbiosIdentity {
    let mut rng = SplitMix64::new(seed);

    // 12-character Apple serial:
    // [0..3]: Manufacturing plant ("C02" = Quanta Computer)
    // [3]:    Half-year code
    // [4]:    Week code (1..26 within half-year)
    // [5..8]: 3-char Base34 unique identifier
    // [8..12]: 4-char model code (e.g. "JV3Q" for iMac19,1)
    let half_year_offset = rng.next_range(2);
    let year_char = YEAR_CODES[(spec.year_index + half_year_offset) % YEAR_CODES.len()] as char;
    let week_idx = rng.next_range(26);
    let week_char = WEEK_CODES[week_idx] as char;

    let u0 = BASE34[rng.next_range(BASE34.len())] as char;
    let u1 = BASE34[rng.next_range(BASE34.len())] as char;
    let u2 = BASE34[rng.next_range(BASE34.len())] as char;

    let serial = format!("C02{year_char}{week_char}{u0}{u1}{u2}{}", spec.serial_model_code);

    // 17-character Apple MLB:
    // C02 + 1-digit year + 2-digit week + 4-char sequence + 4-char EEE + 3-char suffix
    let mlb_year = (9 + half_year_offset) % 10;
    let mlb_week = 1 + (week_idx % 52);
    let mut seq = String::with_capacity(4);
    for _ in 0..4 {
        seq.push(BASE34[rng.next_range(BASE34.len())] as char);
    }
    let mut tail = String::with_capacity(3);
    for _ in 0..3 {
        tail.push(BASE34[rng.next_range(BASE34.len())] as char);
    }
    let mlb = format!("C02{mlb_year}{mlb_week:02}{seq}{}{tail}", spec.mlb_eee_code);

    // RFC 4122 Version 4 UUID (uppercase)
    let mut b = [0u8; 16];
    let r0 = rng.next_u64().to_le_bytes();
    let r1 = rng.next_u64().to_le_bytes();
    b[..8].copy_from_slice(&r0);
    b[8..].copy_from_slice(&r1);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let uuid = format!(
        "{:02X}{:02X}{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    );

    // Apple OUI unicast MAC address (3c:22:fb:xx:xx:xx)
    let m = rng.next_u64().to_le_bytes();
    let mac_address = format!("3c:22:fb:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2]);

    SmbiosIdentity {
        product_name: spec.product_name.to_string(),
        serial,
        mlb,
        uuid,
        mac_address,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_imac19_1_identity_has_valid_structure() {
        let id = generate_smbios(IMAC_19_1, 0x1234_5678_9abc_def0);
        assert_eq!(id.product_name, "iMac19,1");
        assert_eq!(id.serial.len(), 12);
        assert!(id.serial.starts_with("C02"));
        assert!(id.serial.ends_with("JV3Q"));
        assert!(!id.serial.contains('I'));
        assert!(!id.serial.contains('O'));

        assert_eq!(id.mlb.len(), 17);
        assert!(id.mlb.starts_with("C02"));
        assert!(id.mlb.contains("LNV9"));

        assert_eq!(id.uuid.len(), 36);
        assert_eq!(&id.uuid[14..15], "4"); // UUIDv4

        let rom = id.rom_bytes().unwrap();
        assert_eq!(&rom[..3], &[0x3c, 0x22, 0xfb]);
    }

    #[test]
    fn different_seeds_produce_unique_identities() {
        let a = generate_smbios(IMAC_19_1, 1);
        let b = generate_smbios(IMAC_19_1, 2);
        assert_ne!(a.serial, b.serial);
        assert_ne!(a.mlb, b.mlb);
        assert_ne!(a.uuid, b.uuid);
        assert_ne!(a.mac_address, b.mac_address);
    }
}
