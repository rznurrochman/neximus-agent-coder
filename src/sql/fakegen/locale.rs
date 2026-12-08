//! The locales of the fake data generator: English (the word lists of fakegen.rs) and Indonesian. The Indonesian
//! set is small, embedded lists: names (male / female, so a row's name, gender and NIK agree), cities with their
//! real province and regency / city codes (Kemendagri), a few kecamatan each, postal code prefixes and plate letters,
//! street names and kelurahan for addresses (Jl. …, RT/RW, Kel., Kec.), +62 8xx mobile numbers by operator prefix,
//! NIK (16 digits: region, birth date with +40 for women, serial), NPWP (15 digits with its check digit, formatted,
//! or 16 digits), company names (PT / CV / UD …), banks and plates (B 1234 XYZ).
use super::Rng;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Locale {
    #[default]
    En,
    Id,
}

impl Locale {
    pub const ALL: [Locale; 2] = [Locale::En, Locale::Id];
    pub fn as_str(self) -> &'static str {
        match self {
            Locale::En => "en",
            Locale::Id => "id",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Locale::En => "English",
            Locale::Id => "Indonesian",
        }
    }
    pub fn parse(s: &str) -> Locale {
        match s.trim().to_ascii_lowercase().as_str() {
            "id" | "id-id" | "indonesian" | "indonesia" | "bahasa" => Locale::Id,
            _ => Locale::En,
        }
    }
}

// ---------- Indonesian lists ----------

pub const FIRST_M: &[&str] = &["Budi", "Agus", "Andi", "Dedi", "Eko", "Hendra", "Joko", "Rizky", "Fajar", "Arif", "Bayu", "Dimas", "Rudi", "Wahyu", "Yusuf", "Ahmad", "Muhammad", "Irfan", "Teguh", "Bambang", "Slamet", "Hadi", "Rahmat", "Aditya", "Gilang", "Reza", "Ilham", "Fikri", "Dani", "Putu", "Made", "Yohanes", "Stefanus", "Kevin", "Bagus", "Galih"];
pub const FIRST_F: &[&str] = &["Siti", "Dewi", "Sri", "Ayu", "Putri", "Rina", "Wulan", "Indah", "Fitri", "Nur", "Ratna", "Lestari", "Anisa", "Dian", "Maya", "Intan", "Nabila", "Aulia", "Rahma", "Kartika", "Yuni", "Eka", "Mega", "Novi", "Desi", "Nadia", "Salsabila", "Citra", "Ni Luh", "Maria", "Theresia", "Larasati", "Ratih", "Sekar"];
pub const LAST: &[&str] = &["Santoso", "Wijaya", "Saputra", "Pratama", "Hidayat", "Nugroho", "Kurniawan", "Setiawan", "Siregar", "Nasution", "Simanjuntak", "Hutapea", "Sihombing", "Lubis", "Harahap", "Purba", "Ginting", "Sembiring", "Manurung", "Situmorang", "Wibowo", "Susanto", "Gunawan", "Halim", "Rahman", "Hakim", "Syahputra", "Permana", "Ramadhan", "Firmansyah", "Utomo", "Suryadi", "Hartono", "Salim", "Tanjung", "Wahyudi", "Prasetyo", "Sutanto", "Pangaribuan", "Tambunan"];
pub const LAST_F: &[&str] = &["Lestari", "Sari", "Rahmawati", "Puspitasari", "Anggraini", "Safitri", "Wulandari", "Handayani", "Kusumawati", "Permatasari", "Maharani", "Utami"];
pub const STREETS: &[&str] = &["Jl. Merdeka", "Jl. Jend. Sudirman", "Jl. Gatot Subroto", "Jl. Diponegoro", "Jl. Ahmad Yani", "Jl. Pahlawan", "Jl. Imam Bonjol", "Jl. Gajah Mada", "Jl. Hayam Wuruk", "Jl. Pemuda", "Jl. Veteran", "Jl. Kartini", "Jl. Cendrawasih", "Jl. Melati", "Jl. Mawar", "Jl. Anggrek", "Jl. Kenanga", "Jl. Flamboyan", "Jl. Teuku Umar", "Jl. Siliwangi", "Jl. Pattimura", "Jl. Ir. H. Juanda", "Jl. Kebon Sirih", "Jl. Cempaka", "Jl. Raya Pos", "Gg. Mangga", "Jl. Sisingamangaraja", "Jl. Dr. Sutomo"];
pub const KELURAHAN: &[&str] = &["Sukamaju", "Sukajadi", "Sukasari", "Margahayu", "Cempaka Putih", "Kebon Jeruk", "Pasir Kaliki", "Tanjung Rejo", "Sidomulyo", "Karang Anyar", "Mekarsari", "Jatiwaringin", "Gunung Sari", "Kampung Baru", "Sumbersari", "Tegalsari", "Pondok Labu", "Rawamangun", "Kembangan", "Mulyorejo", "Kebon Kalapa", "Sindangsari", "Bojong Rawalumbu", "Sukaraja"];
pub const COMPANY_WORDS: &[&str] = &["Maju", "Jaya", "Sentosa", "Abadi", "Makmur", "Sejahtera", "Mandiri", "Karya", "Mitra", "Sumber", "Rejeki", "Bersama", "Nusantara", "Prima", "Utama", "Indah", "Agung", "Sukses", "Cahaya", "Gemilang", "Global", "Teknologi", "Solusi", "Digital", "Logistik", "Niaga", "Persada", "Perkasa", "Lestari", "Sinar", "Harapan", "Bumi"];
pub const BANKS: &[&str] = &["Bank Central Asia (BCA)", "Bank Rakyat Indonesia (BRI)", "Bank Negara Indonesia (BNI)", "Bank Mandiri", "Bank Syariah Indonesia (BSI)", "CIMB Niaga", "Bank Danamon", "Bank Permata", "Bank Tabungan Negara (BTN)", "OCBC NISP", "Maybank Indonesia", "Panin Bank", "Bank Mega", "Bank BTPN", "Bank Jago", "SeaBank", "Bank DKI", "Bank BJB"];
pub const LOREM_ID: &[&str] = &["data", "produk", "kualitas", "pelanggan", "layanan", "harga", "pengiriman", "cepat", "baik", "sekali", "sangat", "cukup", "barang", "sesuai", "pesanan", "toko", "terima", "kasih", "bagus", "mantap", "rekomendasi", "untuk", "dengan", "yang", "dan", "ini", "itu", "akan", "sudah", "belum", "lagi", "baru", "lama", "warna", "ukuran", "bahan", "nyaman", "awet", "murah", "ramah"];
/// Mobile prefixes of the Indonesian operators (after the 0 / +62).
pub const MOBILE: &[&str] = &["811", "812", "813", "821", "822", "823", "852", "853", "814", "815", "816", "855", "856", "857", "858", "817", "818", "819", "859", "877", "878", "831", "832", "833", "838", "895", "896", "897", "898", "899", "881", "882", "887", "888"];

/// Provinces: Kemendagri code and name.
pub const PROVINCES: &[(&str, &str)] = &[
    ("11", "Aceh"), ("12", "Sumatera Utara"), ("13", "Sumatera Barat"), ("14", "Riau"), ("15", "Jambi"), ("16", "Sumatera Selatan"), ("17", "Bengkulu"), ("18", "Lampung"), ("19", "Kepulauan Bangka Belitung"), ("21", "Kepulauan Riau"),
    ("31", "DKI Jakarta"), ("32", "Jawa Barat"), ("33", "Jawa Tengah"), ("34", "DI Yogyakarta"), ("35", "Jawa Timur"), ("36", "Banten"), ("51", "Bali"), ("52", "Nusa Tenggara Barat"), ("53", "Nusa Tenggara Timur"),
    ("61", "Kalimantan Barat"), ("62", "Kalimantan Tengah"), ("63", "Kalimantan Selatan"), ("64", "Kalimantan Timur"), ("65", "Kalimantan Utara"), ("71", "Sulawesi Utara"), ("72", "Sulawesi Tengah"), ("73", "Sulawesi Selatan"), ("74", "Sulawesi Tenggara"), ("75", "Gorontalo"), ("76", "Sulawesi Barat"),
    ("81", "Maluku"), ("82", "Maluku Utara"), ("91", "Papua"), ("92", "Papua Barat"), ("93", "Papua Selatan"), ("94", "Papua Tengah"), ("95", "Papua Pegunungan"), ("96", "Papua Barat Daya"),
];

/// A city (kota) with its Kemendagri code (province + regency / city), the first three digits of its postal codes,
/// its plate letters and some of its kecamatan (their codes in a NIK are their place in this list, 01, 02 …).
pub struct Region {
    pub city: &'static str,
    pub code: &'static str,
    pub postal: &'static str,
    pub plate: &'static str,
    pub districts: &'static [&'static str],
}

pub const REGIONS: &[Region] = &[
    Region { city: "Banda Aceh", code: "1171", postal: "231", plate: "BL", districts: &["Baiturrahman", "Kuta Alam", "Meuraxa", "Syiah Kuala"] },
    Region { city: "Medan", code: "1275", postal: "202", plate: "BK", districts: &["Medan Baru", "Medan Petisah", "Medan Sunggal", "Medan Helvetia", "Medan Johor"] },
    Region { city: "Padang", code: "1371", postal: "251", plate: "BA", districts: &["Padang Barat", "Padang Timur", "Kuranji", "Koto Tangah"] },
    Region { city: "Pekanbaru", code: "1471", postal: "282", plate: "BM", districts: &["Sukajadi", "Senapelan", "Tampan", "Bukit Raya"] },
    Region { city: "Jambi", code: "1571", postal: "361", plate: "BH", districts: &["Telanaipura", "Jambi Selatan", "Kota Baru"] },
    Region { city: "Palembang", code: "1671", postal: "301", plate: "BG", districts: &["Ilir Barat I", "Ilir Timur I", "Seberang Ulu I", "Kemuning"] },
    Region { city: "Bandar Lampung", code: "1871", postal: "351", plate: "BE", districts: &["Tanjung Karang Pusat", "Kedaton", "Rajabasa", "Way Halim"] },
    Region { city: "Batam", code: "2171", postal: "294", plate: "BP", districts: &["Batam Kota", "Batu Aji", "Lubuk Baja", "Sekupang"] },
    Region { city: "Jakarta Selatan", code: "3171", postal: "121", plate: "B", districts: &["Kebayoran Baru", "Kebayoran Lama", "Tebet", "Setiabudi", "Mampang Prapatan", "Pancoran", "Cilandak"] },
    Region { city: "Jakarta Timur", code: "3172", postal: "131", plate: "B", districts: &["Matraman", "Jatinegara", "Duren Sawit", "Cakung", "Kramat Jati"] },
    Region { city: "Jakarta Pusat", code: "3173", postal: "101", plate: "B", districts: &["Menteng", "Gambir", "Tanah Abang", "Senen", "Kemayoran"] },
    Region { city: "Jakarta Barat", code: "3174", postal: "115", plate: "B", districts: &["Grogol Petamburan", "Kebon Jeruk", "Palmerah", "Cengkareng", "Taman Sari"] },
    Region { city: "Jakarta Utara", code: "3175", postal: "141", plate: "B", districts: &["Kelapa Gading", "Tanjung Priok", "Penjaringan", "Koja"] },
    Region { city: "Bogor", code: "3271", postal: "161", plate: "F", districts: &["Bogor Tengah", "Bogor Utara", "Tanah Sareal"] },
    Region { city: "Bandung", code: "3273", postal: "401", plate: "D", districts: &["Coblong", "Sukajadi", "Cicendo", "Lengkong", "Antapani", "Buahbatu"] },
    Region { city: "Bekasi", code: "3275", postal: "171", plate: "B", districts: &["Bekasi Barat", "Bekasi Timur", "Bekasi Selatan", "Rawalumbu"] },
    Region { city: "Depok", code: "3276", postal: "164", plate: "B", districts: &["Beji", "Pancoran Mas", "Sukmajaya", "Cimanggis"] },
    Region { city: "Surakarta", code: "3372", postal: "571", plate: "AD", districts: &["Laweyan", "Serengan", "Banjarsari", "Jebres"] },
    Region { city: "Semarang", code: "3374", postal: "502", plate: "H", districts: &["Semarang Tengah", "Candisari", "Banyumanik", "Tembalang"] },
    Region { city: "Yogyakarta", code: "3471", postal: "552", plate: "AB", districts: &["Gondokusuman", "Jetis", "Kraton", "Umbulharjo"] },
    Region { city: "Malang", code: "3573", postal: "651", plate: "N", districts: &["Klojen", "Lowokwaru", "Blimbing", "Sukun"] },
    Region { city: "Surabaya", code: "3578", postal: "602", plate: "L", districts: &["Gubeng", "Tegalsari", "Wonokromo", "Sukolilo", "Rungkut"] },
    Region { city: "Tangerang", code: "3671", postal: "151", plate: "B", districts: &["Tangerang", "Karawaci", "Cipondoh", "Ciledug"] },
    Region { city: "Tangerang Selatan", code: "3674", postal: "154", plate: "B", districts: &["Serpong", "Ciputat", "Pamulang", "Pondok Aren"] },
    Region { city: "Denpasar", code: "5171", postal: "802", plate: "DK", districts: &["Denpasar Barat", "Denpasar Selatan", "Denpasar Timur", "Denpasar Utara"] },
    Region { city: "Mataram", code: "5271", postal: "831", plate: "DR", districts: &["Ampenan", "Cakranegara", "Mataram", "Selaparang"] },
    Region { city: "Kupang", code: "5371", postal: "851", plate: "DH", districts: &["Oebobo", "Kelapa Lima", "Maulafa"] },
    Region { city: "Pontianak", code: "6171", postal: "781", plate: "KB", districts: &["Pontianak Kota", "Pontianak Selatan", "Pontianak Barat"] },
    Region { city: "Banjarmasin", code: "6371", postal: "701", plate: "DA", districts: &["Banjarmasin Tengah", "Banjarmasin Utara", "Banjarmasin Selatan"] },
    Region { city: "Balikpapan", code: "6471", postal: "761", plate: "KT", districts: &["Balikpapan Kota", "Balikpapan Selatan", "Balikpapan Utara"] },
    Region { city: "Samarinda", code: "6472", postal: "751", plate: "KT", districts: &["Samarinda Ulu", "Samarinda Ilir", "Sungai Kunjang"] },
    Region { city: "Manado", code: "7171", postal: "951", plate: "DB", districts: &["Wenang", "Malalayang", "Sario", "Tikala"] },
    Region { city: "Makassar", code: "7371", postal: "902", plate: "DD", districts: &["Panakkukang", "Tamalate", "Rappocini", "Ujung Pandang"] },
    Region { city: "Ambon", code: "8171", postal: "971", plate: "DE", districts: &["Sirimau", "Nusaniwe", "Baguala"] },
    Region { city: "Jayapura", code: "9171", postal: "991", plate: "PA", districts: &["Jayapura Utara", "Jayapura Selatan", "Abepura"] },
];

/// The province of a region.
pub fn province(r: &Region) -> &'static str {
    PROVINCES.iter().find(|(c, _)| *c == &r.code[..2]).map(|(_, n)| *n).unwrap_or("")
}

// ---------- the generators ----------

/// The check digit of the Luhn algorithm for these digits (the digit that is appended).
pub fn luhn_digit(digits: &[u8]) -> u8 {
    let mut sum = 0u32;
    for (i, d) in digits.iter().rev().enumerate() {
        let mut x = *d as u32;
        if i % 2 == 0 {
            x *= 2;
            if x > 9 {
                x -= 9;
            }
        }
        sum += x;
    }
    ((10 - sum % 10) % 10) as u8
}

/// Does a string of digits pass the Luhn check?
pub fn luhn_ok(s: &str) -> bool {
    let d: Vec<u8> = s.chars().filter(|c| c.is_ascii_digit()).map(|c| c as u8 - b'0').collect();
    d.len() > 1 && luhn_digit(&d[..d.len() - 1]) == d[d.len() - 1]
}

/// NIK: region (4) + kecamatan (2) + birth day (+40 for women) month year (6) + serial (4).
pub fn nik(rng: &mut Rng, region: usize, district: usize, birth_days: i64, female: bool) -> String {
    let r = &REGIONS[region % REGIONS.len()];
    let (y, m, d) = super::civil_from_days(birth_days);
    format!("{}{:02}{:02}{:02}{:02}{:04}", r.code, district % r.districts.len().max(1) + 1, d + if female { 40 } else { 0 }, m, y.rem_euclid(100), rng.range(1, 9999))
}

/// What a NIK says: (province, city code, birth month/day as written, female). Err when it is not a valid NIK of the
/// regions this generator knows.
pub fn check_nik(s: &str) -> Result<(String, bool), String> {
    if s.len() != 16 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err("a NIK is 16 digits".into());
    }
    let city = &s[..4];
    let r = REGIONS.iter().find(|r| r.code == city).ok_or(format!("unknown region {city}"))?;
    let kec: usize = s[4..6].parse().unwrap_or(0);
    if kec == 0 || kec > r.districts.len() {
        return Err(format!("kecamatan {kec} out of range"));
    }
    let mut day: i64 = s[6..8].parse().unwrap_or(0);
    let female = day > 40;
    if female {
        day -= 40;
    }
    let month: i64 = s[8..10].parse().unwrap_or(0);
    if !(1..=31).contains(&day) || !(1..=12).contains(&month) {
        return Err("bad birth date".into());
    }
    if &s[12..] == "0000" {
        return Err("serial 0000".into());
    }
    Ok((province(r).to_string(), female))
}

/// NPWP: 15 digits (type 2, serial 6, check digit, KPP 3, branch 3), formatted 01.234.567.8-901.000; `digits` 16:
/// the new 16-digit form (0 + the 15 digits, plain).
pub fn npwp(rng: &mut Rng, digits: u8) -> String {
    let kind = *rng.pick(&[1u8, 2, 3, 7, 8, 9]);
    let mut d: Vec<u8> = vec![0, kind];
    for _ in 0..6 {
        d.push(rng.range(0, 9) as u8);
    }
    d.push(luhn_digit(&d));
    let kpp = rng.range(1, 999);
    let branch = if rng.chance(0.85) { 0 } else { rng.range(1, 9) };
    let s: String = d.iter().map(|x| (b'0' + x) as char).collect();
    if digits == 16 {
        format!("0{s}{kpp:03}{branch:03}")
    } else {
        format!("{}.{}.{}.{}-{kpp:03}.{branch:03}", &s[..2], &s[2..5], &s[5..8], &s[8..9])
    }
}

/// Does a 15-digit NPWP (formatted or not, or the 16-digit form) carry a right check digit?
pub fn check_npwp(s: &str) -> bool {
    let d: Vec<u8> = s.chars().filter(|c| c.is_ascii_digit()).map(|c| c as u8 - b'0').collect();
    let d = match d.len() {
        15 => d,
        16 if d[0] == 0 => d[1..].to_vec(),
        _ => return false,
    };
    luhn_digit(&d[..8]) == d[8]
}

/// A mobile number: +62 812-3456-7890 (compact: 081234567890, for short columns).
pub fn phone(rng: &mut Rng, compact: bool) -> String {
    let p = rng.pick(MOBILE);
    let a = rng.range(1000, 9999);
    let b = if rng.chance(0.6) { format!("{:04}", rng.range(0, 9999)) } else { format!("{:03}", rng.range(0, 999)) };
    if compact {
        format!("0{p}{a}{b}")
    } else {
        format!("+62 {p}-{a}-{b}")
    }
}

pub fn company(rng: &mut Rng) -> String {
    let a = *rng.pick(COMPANY_WORDS);
    let mut b = *rng.pick(COMPANY_WORDS);
    if b == a {
        b = "Sejahtera";
    }
    let r = rng.float();
    if r < 0.55 {
        if rng.chance(0.4) {
            format!("PT {a} {b} {}", rng.pick(COMPANY_WORDS))
        } else {
            format!("PT {a} {b}")
        }
    } else if r < 0.8 {
        format!("CV {a} {b}")
    } else if r < 0.88 {
        format!("UD {a} {b}")
    } else if r < 0.94 {
        format!("Koperasi {a} {b}")
    } else {
        format!("PT {a} {b} Tbk")
    }
}

pub fn postal(rng: &mut Rng, region: usize) -> String {
    format!("{}{:02}", REGIONS[region % REGIONS.len()].postal, rng.range(10, 99))
}

/// Jl. Melati No. 12, RT 003/RW 007, Kel. Sukajadi, Kec. Coblong, Kota Bandung, Jawa Barat 40135 (short: Jl. Melati
/// No. 12, Bandung).
pub fn address(rng: &mut Rng, region: usize, district: usize, short: bool) -> String {
    let r = &REGIONS[region % REGIONS.len()];
    let street = format!("{} No. {}", rng.pick(STREETS), rng.range(1, 250));
    if short {
        return format!("{street}, {}", r.city);
    }
    let kota = if r.city.starts_with("Jakarta") { format!("Kota Adm. {}", r.city) } else { format!("Kota {}", r.city) };
    format!("{street}, RT {:03}/RW {:03}, Kel. {}, Kec. {}, {kota}, {} {}", rng.range(1, 15), rng.range(1, 12), rng.pick(KELURAHAN), r.districts[district % r.districts.len()], province(r), postal(rng, region))
}

/// B 1234 XYZ (the letters of the row's city).
pub fn plate(rng: &mut Rng, region: usize) -> String {
    const L: &[u8] = b"ABCDEFGHJKLMNPRSTUVWXYZ";
    let n = rng.range(1, 3) as usize;
    let tail: String = (0..n).map(|_| L[rng.range(0, L.len() as i64 - 1) as usize] as char).collect();
    format!("{} {} {tail}", REGIONS[region % REGIONS.len()].plate, rng.range(1, 9999))
}

#[cfg(test)]
mod tests {
    use super::super::days_from_civil;
    use super::*;

    #[test]
    fn sql_gen_id_nik_npwp_phone() {
        let mut r = Rng::new(3);
        for i in 0..2000 {
            let female = i % 2 == 1;
            let born = days_from_civil(1960, 1, 1) + r.range(0, 17000);
            let (y, m, d) = super::super::civil_from_days(born);
            let n = nik(&mut r, i, i * 7, born, female);
            let (prov, f) = check_nik(&n).unwrap_or_else(|e| panic!("{n}: {e}"));
            assert_eq!(f, female, "{n}");
            assert!(!prov.is_empty());
            assert_eq!(&n[6..8], format!("{:02}", d + if female { 40 } else { 0 }));
            assert_eq!(&n[8..12], format!("{m:02}{:02}", y % 100));
            let p = npwp(&mut r, 15);
            assert_eq!(p.len(), 20, "{p}");
            assert_eq!(&p[2..3], ".");
            assert_eq!(&p[12..13], "-");
            assert!(check_npwp(&p), "{p}");
            let p16 = npwp(&mut r, 16);
            assert!(p16.len() == 16 && p16.starts_with('0') && check_npwp(&p16), "{p16}");
            let ph = phone(&mut r, false);
            assert!(ph.starts_with("+62 8"), "{ph}");
            let digits: String = ph.chars().filter(|c| c.is_ascii_digit()).collect();
            assert!((11..=14).contains(&digits.len()), "{ph}");
            let c = phone(&mut r, true);
            assert!(c.starts_with("08") && c.len() <= 13 && c.chars().all(|x| x.is_ascii_digit()), "{c}");
            let pl = plate(&mut r, i);
            let parts: Vec<&str> = pl.split(' ').collect();
            assert_eq!(parts.len(), 3, "{pl}");
            assert!(parts[1].parse::<u32>().unwrap() >= 1);
            let z = postal(&mut r, i);
            assert!(z.len() == 5 && z.chars().all(|x| x.is_ascii_digit()));
        }
        // a wrong check digit, a wrong region, a 0000 serial
        assert!(!check_npwp("01.234.567.0-901.000"));
        assert!(check_npwp("01.234.567.4-901.000"));
        assert!(check_nik("9999010101900001").is_err());
        assert!(check_nik("3273014101900000").is_err());
        assert_eq!(check_nik("3273014101900001").unwrap(), ("Jawa Barat".to_string(), true));
        assert!(luhn_ok("4111111111111111"));
        assert!(!luhn_ok("4111111111111112"));
        // every region's province is known, and its plate is set
        for reg in REGIONS {
            assert!(!province(reg).is_empty(), "{}", reg.city);
            assert!(!reg.plate.is_empty() && !reg.districts.is_empty());
        }
        let a = address(&mut r, 14, 0, false);
        assert!(a.starts_with("J") || a.starts_with("G"));
        assert!(a.contains("RT 0") && a.contains("Kel. ") && a.contains("Kec. Coblong") && a.contains("Kota Bandung, Jawa Barat 401"), "{a}");
        let c = company(&mut r);
        assert!(["PT ", "CV ", "UD ", "Koperasi "].iter().any(|p| c.starts_with(p)), "{c}");
    }
}
