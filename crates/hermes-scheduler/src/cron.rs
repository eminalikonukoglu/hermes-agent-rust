//! Cron ifade ayrıştırıcı + sonraki-çalışma hesabı (docs/09 §2 `cron.rs`
//! karşılığı; Phase 3 kapsam maddesi).
//!
//! **Sözleşme kararları (commit notunda da sabit):**
//!
//! - Standart 5 alan: `dakika saat ayın-günü ay haftanın-günü`. Dizi (`a,b`),
//!   aralık (`a-b`), adım (`*/n`, `a-b/n`, `a/n`) ve üç harfli adlar
//!   (`JAN`, `MON`) desteklenir. `a/n`, vixie-cron anlamıyla `a-max/n`'dir.
//! - `@daily`/`@hourly`/`@weekly` takma adları kanonik 5 alana açılır
//!   (kapsam kararı: yalnız bu üçü — görev tanımı bunları şart koşar).
//! - `dow` 0–7: 0 ve 7 Pazar (vixie paritesi); 7 → 0 normalize edilir.
//! - **dom/dow OR kuralı (vixie):** her iki alan da kısıtlıysa gün eşleşmesi
//!   `dom ∨ dow`; yalnız biri kısıtlıysa kısıtlı olan geçerlidir.
//! - `next_after(t)` = **t'den kesinlikle sonra** ilk dakika taneğindeki
//!   tetikleme anı; `t` tam tetik anına denk gelirse bir sonraki tur döner.
//! - **DST kararları (vixie-cron paritesi):** ileri kayma boşluğuna düşen
//!   (hiç var olmayan) duvar-saati **koşmaz** — bir sonraki tetikleme,
//!   bir sonraki günün aynı duvar-saatinde gelir. Geri kaymada belirsiz
//!   (iki kez gerçekleşen) duvar-saati **erken** an ile çözülür.
//! - Arama 1826 gün (≈5 yıl, artık yıllar dahil) ile sınırlıdır: `0 0 29 2 *`
//!   gibi nadir ifadeler birkaç yıl sonraya taşınabilir; sınır aşımı
//!   `None` döner (sessiz sonsuz döngü yok; yıl-asır kenarı: 2100 artık değil).

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

use chrono::{
    DateTime, Datelike, Duration, MappedLocalTime, NaiveDate, NaiveDateTime, TimeZone, Timelike,
};
use thiserror::Error;

/// Maksimum arama penceresi (gün): ≈5 yıl; artık yıl döngüsünü kapsar.
const SEARCH_WINDOW_DAYS: i64 = 1826;

/// Dakika taraması için ikinci güvenlik sınırı (adım başına en az +1 dk).
const MAX_LOOP_STEPS: usize = 4_000_000;

/// Cron ifade hataları.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CronError {
    /// Alan sayısı 5 değil.
    #[error("cron ifadesi 5 alan bekledi, {0} buldu: '{1}'")]
    WrongFieldCount(usize, String),
    /// Alan içindeki bileşen geçersiz.
    #[error("geçersiz cron alanı '{field}': {detail}")]
    InvalidField {
        /// Hangi alan (minute/hour/day-of-month/month/day-of-week).
        field: &'static str,
        /// Neden.
        detail: String,
    },
    /// Bilinmeyen `@takma-ad`.
    #[error("bilinmeyen takma ad: {0} (desteklenenler: @daily, @hourly, @weekly)")]
    UnknownAlias(String),
    /// İfade boş.
    #[error("cron ifadesi boş")]
    Empty,
}

/// Tek alanın değer kümesi: `*` (her değer) veya açık küme.
#[derive(Debug, Clone, PartialEq, Eq)]
enum FieldValues {
    /// `*`: alanın tüm aralığı.
    Any,
    /// Ayrık değerler (artan sıralı; `BTreeSet` garantisi).
    Set(BTreeSet<u32>),
}

impl FieldValues {
    /// Değer kümede mi? [`FieldValues::Any`] her değeri kabul eder.
    fn matches(&self, value: u32) -> bool {
        match self {
            Self::Any => true,
            Self::Set(set) => set.contains(&value),
        }
    }

    /// Kümede `value`'dan büyük en küçük değer.
    fn next_above(&self, value: u32) -> Option<u32> {
        match self {
            Self::Any => Some(value + 1),
            Self::Set(set) => set.iter().find(|candidate| **candidate > value).copied(),
        }
    }

    /// Kısıtlı mı (`*` değil)? dom/dow OR kuralının girdisi.
    fn is_restricted(&self) -> bool {
        matches!(self, Self::Set(_))
    }
}

/// Ayrıştırılmış cron ifadesi.
///
/// Sıralama kararlıdır (`BTreeSet`): aynı ifade her zaman aynı küme üretir.
/// Serileştirme ihtiyacı iş tanımlarında ham metinle karşılanır
/// ([`CronExpr::to_string`] kanonik 5-alan biçimi üretir ve yeniden
/// ayrıştırılabilir).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronExpr {
    minutes: FieldValues,
    hours: FieldValues,
    day_of_month: FieldValues,
    months: FieldValues,
    day_of_week: FieldValues,
}

/// Alan tanımları: (ad, min, max). dow üst sınırı 7: vixie paritesi
/// gereği 7 (Pazar) kabul edilir ve [`CronExpr::parse`] 0'a normalize eder.
const FIELD_MINUTE: (&str, u32, u32) = ("minute", 0, 59);
const FIELD_HOUR: (&str, u32, u32) = ("hour", 0, 23);
const FIELD_DOM: (&str, u32, u32) = ("day-of-month", 1, 31);
const FIELD_MONTH: (&str, u32, u32) = ("month", 1, 12);
const FIELD_DOW: (&str, u32, u32) = ("day-of-week", 0, 7);

const MONTH_NAMES: [&str; 12] = [
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];
const DOW_NAMES: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];

impl CronExpr {
    /// Cron ifadesini ayrıştırır.
    ///
    /// # Errors
    /// [`CronError`] — alan sayısı, değer aralığı, adım veya ad hataları.
    pub fn parse(raw: &str) -> Result<Self, CronError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(CronError::Empty);
        }
        // Takma adlar kanonik 5 alana açılır (docs/01 §3.12 cron dilimi).
        let expanded = match trimmed.to_ascii_lowercase().as_str() {
            "@daily" => "0 0 * * *".to_owned(),
            "@hourly" => "0 * * * *".to_owned(),
            "@weekly" => "0 0 * * 0".to_owned(),
            other if other.starts_with('@') => {
                return Err(CronError::UnknownAlias(trimmed.to_owned()));
            }
            _ => trimmed.to_owned(),
        };

        let tokens: Vec<&str> = expanded.split_whitespace().collect();
        if tokens.len() != 5 {
            return Err(CronError::WrongFieldCount(tokens.len(), raw.to_owned()));
        }

        let minutes = parse_field(FIELD_MINUTE, tokens[0], &[])?;
        let hours = parse_field(FIELD_HOUR, tokens[1], &[])?;
        let day_of_month = parse_field(FIELD_DOM, tokens[2], &[])?;
        let months = parse_field(FIELD_MONTH, tokens[3], &MONTH_NAMES)?;
        let mut day_of_week = parse_field(FIELD_DOW, tokens[4], &DOW_NAMES)?;
        // vixie paritesi: dow 7 == 0 (Pazar).
        if let FieldValues::Set(set) = &mut day_of_week
            && set.remove(&7)
        {
            set.insert(0);
        }

        Ok(Self {
            minutes,
            hours,
            day_of_month,
            months,
            day_of_week,
        })
    }

    /// Dakika alanı eşleşmesi.
    #[must_use]
    pub fn matches_minute(&self, minute: u32) -> bool {
        self.minutes.matches(minute)
    }

    /// Gün eşleşmesi (vixie dom/dow OR kuralı).
    #[must_use]
    pub fn matches_day(&self, date: NaiveDate) -> bool {
        let dom_ok = self.day_of_month.matches(date.day());
        let dow_ok = self
            .day_of_week
            .matches(date.weekday().num_days_from_sunday());
        match (
            self.day_of_month.is_restricted(),
            self.day_of_week.is_restricted(),
        ) {
            (true, true) => dom_ok || dow_ok,
            _ => dom_ok && dow_ok,
        }
    }

    /// Ay eşleşmesi.
    #[must_use]
    pub fn matches_month(&self, month: u32) -> bool {
        self.months.matches(month)
    }

    /// `after`'dan **kesinlikle sonra** ilk tetikleme anı.
    ///
    /// DST ileri kaymasına düşen dakikalar koşmaz (vixie paritesi); geri
    /// kaymada belirsiz dakikalar erken an ile çözülür. Arama
    /// [`SEARCH_WINDOW_DAYS`] günle sınırlıdır; bulunamazsa `None`.
    #[must_use]
    pub fn next_after<Tz: TimeZone>(&self, after: &DateTime<Tz>) -> Option<DateTime<Tz>> {
        let tz = after.timezone();
        // Dakika taneğine kırp, bir dakika ilerle: "kesinlikle sonra".
        let mut candidate = after
            .naive_local()
            .with_second(0)?
            .with_nanosecond(0)?
            .checked_add_signed(Duration::minutes(1))?;
        // Arama penceresi; aşırı büyük girişte taşma → pencere yok sayılır.
        let deadline = candidate
            .date()
            .checked_add_signed(Duration::days(SEARCH_WINDOW_DAYS))?;

        for _ in 0..MAX_LOOP_STEPS {
            if candidate.date() > deadline {
                return None;
            }
            let date = candidate.date();
            if !self.matches_month(date.month()) {
                candidate = first_of_next_month(date)?;
                continue;
            }
            if !self.matches_day(date) {
                candidate = date.succ_opt()?.and_hms_opt(0, 0, 0)?;
                continue;
            }
            let hour = candidate.hour();
            if !self.hours.matches(hour) {
                candidate = match self.hours.next_above(hour) {
                    Some(next_hour) if next_hour < 24 => date.and_hms_opt(next_hour, 0, 0)?,
                    // Bu günün saatleri tükendi: ertesi gün 00:00.
                    _ => date.succ_opt()?.and_hms_opt(0, 0, 0)?,
                };
                continue;
            }
            let minute = candidate.minute();
            if !self.minutes.matches(minute) {
                candidate = match self.minutes.next_above(minute) {
                    Some(next_minute) if next_minute < 60 => {
                        date.and_hms_opt(hour, next_minute, 0)?
                    }
                    // Bu saat tükendi: sonraki saat dakika 0'dan bakılır.
                    _ => candidate
                        .checked_add_signed(Duration::hours(1))?
                        .with_minute(0)?,
                };
                continue;
            }
            // Duvar-saati → an çözümü (DST kararları burada).
            match tz.from_local_datetime(&candidate) {
                MappedLocalTime::Single(moment) => return Some(moment),
                MappedLocalTime::Ambiguous(earliest, _) => return Some(earliest),
                // DST boşluğu: bu duvar-saati hiç var olmadı (vixie: koşmaz).
                // 1 dk ilerleyip tarama devam eder; boşluk sonrası saat
                // artık ifade saatlerine uymazsa tarama doğal olarak sonraki
                // günün eşleşmesine taşınır.
                MappedLocalTime::None => {
                    candidate = candidate.checked_add_signed(Duration::minutes(1))?;
                }
            }
        }
        None
    }
}

/// Ayın ilk gününden sonraki ayın 1'i, dakika 00:00 (ay atlaması).
fn first_of_next_month(date: NaiveDate) -> Option<NaiveDateTime> {
    let (year, month) = if date.month() == 12 {
        (date.year() + 1, 1)
    } else {
        (date.year(), date.month() + 1)
    };
    NaiveDate::from_ymd_opt(year, month, 1)?.and_hms_opt(0, 0, 0)
}

/// Tek alanı ayrıştırır: bileşen listesi (`a,b,c`) + aralık/adım.
fn parse_field(
    field: (&'static str, u32, u32),
    token: &str,
    names: &[&str],
) -> Result<FieldValues, CronError> {
    let (name, min, max) = field;
    if token == "*" {
        return Ok(FieldValues::Any);
    }
    let allow_names = !names.is_empty();
    let mut values = BTreeSet::new();
    for component in token.split(',') {
        if component.is_empty() {
            return Err(CronError::InvalidField {
                field: name,
                detail: "boş bileşen (ör. '1,,2')".to_owned(),
            });
        }
        let (range_part, step) = match component.split_once('/') {
            Some((range, step)) => (range, parse_number(name, step, false)?),
            None => (component, 1),
        };
        if step == 0 {
            return Err(CronError::InvalidField {
                field: name,
                detail: format!("adım 0 olamaz ('{component}')"),
            });
        }
        // `*` aralığı: alanın tüm aralığı (vixie `*/n` paritesi).
        let (lo, hi) = if range_part == "*" {
            (min, max)
        } else {
            match range_part.split_once('-') {
                Some((a, b)) => (
                    parse_number(name, a, allow_names)?,
                    parse_number(name, b, allow_names)?,
                ),
                None => {
                    let single = parse_number(name, range_part, allow_names)?;
                    (single, single)
                }
            }
        };
        if lo < min || lo > max || hi < lo || hi > max {
            return Err(CronError::InvalidField {
                field: name,
                detail: format!("aralık {lo}-{hi} sınırlar {min}..={max} içinde değil"),
            });
        }
        // `a/n` vixie anlamı: a-max/n (tek değer + adım).
        let hi = if range_part.split_once('-').is_none() && step > 1 {
            max
        } else {
            hi
        };
        let mut cursor = lo;
        while cursor <= hi {
            values.insert(cursor);
            cursor += step;
        }
    }
    if values.is_empty() {
        return Err(CronError::InvalidField {
            field: name,
            detail: format!("'{token}' hiç değer üretmedi"),
        });
    }
    Ok(FieldValues::Set(values))
}

/// Sayı veya ad ayrıştırır; `allow_names` açıkken üç harfli adlar kabul edilir.
fn parse_number(field: &'static str, token: &str, allow_names: bool) -> Result<u32, CronError> {
    if token.is_empty() {
        return Err(CronError::InvalidField {
            field,
            detail: "boş sayı".to_owned(),
        });
    }
    if token.bytes().all(|byte| byte.is_ascii_digit()) {
        return token.parse::<u32>().map_err(|err| CronError::InvalidField {
            field,
            detail: format!("'{token}' sayı değil: {err}"),
        });
    }
    if allow_names {
        let upper = token.to_ascii_uppercase();
        if let Some(index) = MONTH_NAMES
            .iter()
            .position(|name| *name == upper)
            .or_else(|| DOW_NAMES.iter().position(|name| *name == upper))
        {
            // Ay tablosu 1-tabanlı (JAN=1), dow 0-tabanlı (SUN=0).
            return Ok(u32::try_from(index).unwrap_or(0) + u32::from(field == FIELD_MONTH.0));
        }
    }
    Err(CronError::InvalidField {
        field,
        detail: format!("'{token}' tanınmayan değer/ad"),
    })
}

impl FromStr for CronExpr {
    type Err = CronError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for CronExpr {
    /// Kanonik 5-alan biçimi: `*` alanlar `*`, kümler virgülle ayrılır.
    /// Çıktı yeniden [`CronExpr::parse`] ile aynı ifadeyi üretir.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fields = [
            &self.minutes,
            &self.hours,
            &self.day_of_month,
            &self.months,
            &self.day_of_week,
        ];
        for (index, field) in fields.iter().enumerate() {
            if index > 0 {
                f.write_str(" ")?;
            }
            match field {
                FieldValues::Any => f.write_str("*")?,
                FieldValues::Set(set) => {
                    let joined: Vec<String> = set.iter().map(ToString::to_string).collect();
                    f.write_str(&joined.join(","))?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use chrono::{Offset, Utc};
    use chrono_tz::Tz;

    /// (2026, 1, 15, 12, 34) UTC anı.
    fn utc_2026() -> DateTime<Utc> {
        NaiveDate::from_ymd_opt(2026, 1, 15)
            .unwrap()
            .and_hms_opt(12, 34, 0)
            .unwrap()
            .and_local_timezone(Utc)
            .single()
            .unwrap()
    }

    fn berlin(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Tz> {
        NaiveDate::from_ymd_opt(y, m, d)
            .unwrap()
            .and_hms_opt(h, min, 0)
            .unwrap()
            .and_local_timezone(Tz::Europe__Berlin)
            .single()
            .unwrap()
    }

    /// Belirsiz (geri kaymada iki kez gerçekleşen) duvar-saati için ERKEN an.
    fn berlin_earliest(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Tz> {
        let naive = NaiveDate::from_ymd_opt(y, m, d)
            .unwrap()
            .and_hms_opt(h, min, 0)
            .unwrap();
        match Tz::Europe__Berlin.from_local_datetime(&naive) {
            MappedLocalTime::Single(moment) => moment,
            MappedLocalTime::Ambiguous(earliest, _) => earliest,
            MappedLocalTime::None => panic!("{naive} Europe/Berlin'de yok"),
        }
    }

    fn utc(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Utc> {
        NaiveDate::from_ymd_opt(y, m, d)
            .unwrap()
            .and_hms_opt(h, min, 0)
            .unwrap()
            .and_local_timezone(Utc)
            .single()
            .unwrap()
    }

    #[test]
    fn parse_temel_ve_kanonik_gosterim() {
        let expr = CronExpr::parse("*/15 9-17 * * MON-FRI").unwrap();
        assert!(expr.matches_minute(0) && expr.matches_minute(15) && expr.matches_minute(45));
        assert!(!expr.matches_minute(10));
        assert!(expr.matches_day(NaiveDate::from_ymd_opt(2026, 1, 12).unwrap())); // Pazartesi
        assert!(!expr.matches_day(NaiveDate::from_ymd_opt(2026, 1, 11).unwrap())); // Pazar
        // Kanonik gösterim geri ayrıştırılabilir.
        let again = CronExpr::parse(&expr.to_string()).unwrap();
        assert_eq!(expr, again);
    }

    #[test]
    fn takma_adlar_kanonik_olur() {
        assert_eq!(
            CronExpr::parse("@daily").unwrap(),
            CronExpr::parse("0 0 * * *").unwrap()
        );
        assert_eq!(
            CronExpr::parse("@HOURLY").unwrap(),
            CronExpr::parse("0 * * * *").unwrap()
        );
        assert_eq!(
            CronExpr::parse("@weekly").unwrap(),
            CronExpr::parse("0 0 * * 0").unwrap()
        );
        let err = CronExpr::parse("@yearly").err().unwrap();
        assert!(matches!(err, CronError::UnknownAlias(_)), "{err}");
    }

    #[test]
    fn dow_7_pazar_normalize() {
        let expr = CronExpr::parse("0 0 * * 7").unwrap();
        assert_eq!(expr, CronExpr::parse("0 0 * * 0").unwrap());
        assert!(expr.matches_day(NaiveDate::from_ymd_opt(2026, 1, 11).unwrap())); // Pazar
        // Kanonik gösterim 0 yazar.
        assert!(expr.to_string().ends_with(" 0"));
    }

    #[test]
    fn parse_hatalari() {
        assert!(matches!(
            CronExpr::parse("0 0 * *").err(),
            Some(CronError::WrongFieldCount(4, _))
        ));
        assert!(matches!(
            CronExpr::parse("0 0 * * * *").err(),
            Some(CronError::WrongFieldCount(6, _))
        ));
        assert!(matches!(
            CronExpr::parse("60 0 * * *").err(),
            Some(CronError::InvalidField {
                field: "minute",
                ..
            })
        ));
        assert!(matches!(
            CronExpr::parse("0 24 * * *").err(),
            Some(CronError::InvalidField { field: "hour", .. })
        ));
        assert!(matches!(
            CronExpr::parse("0 0 32 * *").err(),
            Some(CronError::InvalidField {
                field: "day-of-month",
                ..
            })
        ));
        assert!(matches!(
            CronExpr::parse("0 0 5-35 * *").err(),
            Some(CronError::InvalidField {
                field: "day-of-month",
                ..
            })
        ));
        assert!(matches!(
            CronExpr::parse("0 0 * 13 *").err(),
            Some(CronError::InvalidField { field: "month", .. })
        ));
        assert!(matches!(
            CronExpr::parse("0 0 * * 8").err(),
            Some(CronError::InvalidField {
                field: "day-of-week",
                ..
            })
        ));
        assert!(matches!(
            CronExpr::parse("*/0 * * * *").err(),
            Some(CronError::InvalidField {
                field: "minute",
                ..
            })
        ));
        assert!(matches!(
            CronExpr::parse("1,,2 * * * *").err(),
            Some(CronError::InvalidField { .. })
        ));
        assert!(matches!(
            CronExpr::parse("FROZ * * * *").err(),
            Some(CronError::InvalidField { .. })
        ));
        assert!(matches!(
            CronExpr::parse("   ").err(),
            Some(CronError::Empty)
        ));
    }

    #[test]
    fn her_dakika_sonraki_dakika() {
        let expr = CronExpr::parse("* * * * *").unwrap();
        let after = utc_2026();
        let next = expr.next_after(&after).unwrap();
        assert_eq!(next.timestamp(), after.timestamp() + 60);
    }

    #[test]
    fn tam_tetik_anindan_sonraki_tur() {
        // after tam tetik anına denk gelirse sonuç BİR SONRAKİ turdur.
        let expr = CronExpr::parse("0 12 * * *").unwrap();
        let next = expr.next_after(&utc(2026, 1, 15, 12, 0)).unwrap();
        assert_eq!(next, utc(2026, 1, 16, 12, 0));
    }

    #[test]
    fn gunluk_is_gece_yarisini_gecer() {
        let expr = CronExpr::parse("30 4 * * *").unwrap();
        let next = expr.next_after(&utc(2026, 1, 15, 23, 10)).unwrap();
        assert_eq!(next, utc(2026, 1, 16, 4, 30));
    }

    #[test]
    fn gece_yarisi_isi_kendisinden_sonra_ertesi_gune_tasir() {
        let expr = CronExpr::parse("@daily").unwrap();
        let next = expr.next_after(&utc(2026, 1, 15, 0, 0)).unwrap();
        assert_eq!(next, utc(2026, 1, 16, 0, 0));
    }

    #[test]
    fn vixie_dom_dow_or_kurali() {
        // "13. gün YA DA cuma".
        let expr = CronExpr::parse("0 0 13 * 5").unwrap();
        assert!(expr.matches_day(NaiveDate::from_ymd_opt(2026, 2, 13).unwrap()));
        // 2026-02-20 cuma ama 13 değil → OR ile eşleşir.
        assert!(expr.matches_day(NaiveDate::from_ymd_opt(2026, 2, 20).unwrap()));
        // 2026-02-14 cumartesi ve 13 değil → eşleşmez.
        assert!(!expr.matches_day(NaiveDate::from_ymd_opt(2026, 2, 14).unwrap()));

        // 14 şubat sonrası ilk tetik: 20 şubat (cuma yolu).
        let next = expr.next_after(&utc(2026, 2, 14, 1, 0)).unwrap();
        assert_eq!(
            next.naive_utc(),
            NaiveDate::from_ymd_opt(2026, 2, 20)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap()
        );
    }

    #[test]
    fn subat_29_dort_yilda_bir() {
        let expr = CronExpr::parse("0 0 29 2 *").unwrap();
        let next = expr.next_after(&utc(2026, 1, 1, 0, 0)).unwrap();
        assert_eq!(
            next.naive_utc(),
            NaiveDate::from_ymd_opt(2028, 2, 29)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap()
        );
        // 2028-02-29'dan sonra sıradaki: 2032 (2029/2030/2031 artık değil).
        let next2 = expr.next_after(&utc(2028, 3, 1, 0, 0)).unwrap();
        assert_eq!(
            next2.naive_utc(),
            NaiveDate::from_ymd_opt(2032, 2, 29)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap()
        );
    }

    #[test]
    fn imkansiz_ifade_none_doner() {
        // Şubat 31 günü hiçbir yıl yoktur: pencere içinde bulunamaz.
        let expr = CronExpr::parse("0 0 31 2 *").unwrap();
        assert!(expr.next_after(&utc_2026()).is_none());
    }

    #[test]
    fn dst_ileri_kayma_boslugu_kosmaz_berlin_2026() {
        // Avrupa/Berlin 2026-03-29: 02:00 → 03:00 (02:xx hiç var olmadı).
        // Vixie paritesi: 02:30 işi O GÜN KOŞMAZ; sıradaki tetikleme bir
        // sonraki günün 02:30'udur (+02:00 CEST).
        let expr = CronExpr::parse("30 2 * * *").unwrap();
        let next = expr.next_after(&berlin(2026, 3, 28, 12, 0)).unwrap();
        assert_eq!(next, berlin(2026, 3, 30, 2, 30));
        assert_eq!(
            next.offset().fix().local_minus_utc(),
            2 * 3600,
            "sonraki gün yaz saati ofsetinde"
        );
    }

    #[test]
    fn dst_geri_kayma_belirsiz_saat_erken_an() {
        // Avrupa/Berlin 2026-10-25: 03:00 → 02:00 (02:xx iki kez gerçekleşir).
        // Karar: erken an (+02:00) seçilir.
        let expr = CronExpr::parse("30 2 * * *").unwrap();
        let next = expr.next_after(&berlin(2026, 10, 24, 12, 0)).unwrap();
        assert_eq!(next, berlin_earliest(2026, 10, 25, 2, 30));
        assert_eq!(next.offset().fix().local_minus_utc(), 2 * 3600);
    }

    #[test]
    fn ay_basi_oglen() {
        let expr = CronExpr::parse("0 12 1 * *").unwrap();
        let next = expr.next_after(&utc_2026()).unwrap();
        assert_eq!(
            next.naive_utc(),
            NaiveDate::from_ymd_opt(2026, 2, 1)
                .unwrap()
                .and_hms_opt(12, 0, 0)
                .unwrap()
        );
    }

    #[test]
    fn mesai_saati_hafta_ici() {
        let expr = CronExpr::parse("0 9-17 * * MON-FRI").unwrap();
        // 2026-01-16 Cuma 18:00 → Pazartesi 09:00.
        let next = expr.next_after(&utc(2026, 1, 16, 18, 0)).unwrap();
        assert_eq!(
            next.naive_utc(),
            NaiveDate::from_ymd_opt(2026, 1, 19)
                .unwrap()
                .and_hms_opt(9, 0, 0)
                .unwrap()
        );
    }

    #[test]
    fn a_n_adimi_max_kadar_gider() {
        // Vixie `5/15` = 5,20,35,50.
        let expr = CronExpr::parse("5/15 * * * *").unwrap();
        for minute in [5, 20, 35, 50] {
            assert!(expr.matches_minute(minute), "{minute}");
        }
        assert!(!expr.matches_minute(0));
        assert!(!expr.matches_minute(10));
    }

    #[test]
    fn arama_penceresi_tasmasi() {
        // 2097-03-01'den itibaren şubat-29: 2098/2099/2100 (artık değil),
        // 2101-2103 → ilk eşleşme 2104-02-29, pencerenin dışında.
        let expr = CronExpr::parse("0 0 29 2 *").unwrap();
        assert!(
            expr.next_after(&utc(2097, 3, 1, 0, 0)).is_none(),
            "pencere dışı None dönmeli"
        );
    }

    #[test]
    fn gun_isimleri_buyuk_kucuk_harf_bagimsiz() {
        let expr = CronExpr::parse("0 0 * * sun").unwrap();
        assert_eq!(expr, CronExpr::parse("0 0 * * SUN").unwrap());
        let month_expr = CronExpr::parse("0 0 1 jan,jul *").unwrap();
        assert!(month_expr.matches_month(1) && month_expr.matches_month(7));
        assert!(!month_expr.matches_month(2));
    }

    #[test]
    fn saha_bilesenleri_birlesir() {
        let expr = CronExpr::parse("0 0 1,15 3-5 *").unwrap();
        for day in [1, 15] {
            for month in [3, 4, 5] {
                assert!(expr.matches_day(NaiveDate::from_ymd_opt(2026, month, day).unwrap()));
            }
        }
        assert!(!expr.matches_day(NaiveDate::from_ymd_opt(2026, 3, 2).unwrap()));
        assert!(!expr.matches_month(6));
    }

    #[test]
    fn saat_23_sonrasi_ertesi_gune_atlar() {
        // 23:59'dan sonra "0 23 * * *": ertesi gün 23:00.
        let expr = CronExpr::parse("0 23 * * *").unwrap();
        let next = expr.next_after(&utc(2026, 1, 15, 23, 59)).unwrap();
        assert_eq!(next, utc(2026, 1, 16, 23, 0));
    }
}
