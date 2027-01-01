use objc2::rc::autoreleasepool;
use objc2_foundation::{NSDate, NSDateFormatter, NSLocale};
use workshop::Kind;

use crate::i18n::{Arg, tr, trf, trp};

#[allow(clippy::cast_precision_loss)]
pub fn compact(value: u64) -> String {
    if value >= 1_000_000 {
        let scaled = format!("{:.1}", value as f64 / 1_000_000.0);
        return trf("%@M", &[Arg::Text(scaled)]);
    }
    if value >= 1000 {
        let scaled = format!("{:.1}", value as f64 / 1000.0);
        return trf("%@K", &[Arg::Text(scaled)]);
    }
    return value.to_string();
}

#[allow(clippy::cast_precision_loss)]
pub fn megabytes(bytes: u64) -> String {
    let value = bytes as f64 / 1_000_000.0;
    let text = if bytes < 10_000_000 {
        format!("{value:.1}")
    } else {
        format!("{value:.0}")
    };
    return trf("%@ MB", &[Arg::Text(text)]);
}

pub fn subscribers(count: u64) -> String {
    return trp("%ld subscribers", i64::try_from(count).unwrap_or(i64::MAX));
}

pub fn stars(stars: i32, votes: u64) -> String {
    if stars <= 0 {
        return tr("Not rated");
    }
    let filled: String = "★".repeat(usize::try_from(stars).unwrap_or(0).min(5));
    return format!("{filled} ({})", compact(votes));
}

pub fn rating(stars_value: Option<u8>, votes: Option<u64>) -> String {
    match (stars_value, votes) {
        (Some(value), Some(votes)) if votes > 0 => stars(i32::from(value), votes),
        _ => tr("Not rated"),
    }
}

pub fn percent(done: u64, total: u64) -> u32 {
    if total == 0 {
        return 0;
    }
    let value = done.min(total).saturating_mul(100) / total;
    return u32::try_from(value).unwrap_or(100);
}

pub fn date(timestamp: i64) -> String {
    return autoreleasepool(|_| {
        let formatter = NSDateFormatter::new();
        formatter.setLocale(Some(&NSLocale::localeWithLocaleIdentifier(&crate::ui::ns(
            crate::i18n::we_language(),
        ))));
        formatter.setLocalizedDateFormatFromTemplate(&crate::ui::ns("yMMMd"));
        #[allow(clippy::cast_precision_loss)]
        let date = NSDate::dateWithTimeIntervalSince1970(timestamp as f64);
        return formatter.stringFromDate(&date).to_string();
    });
}

pub fn kind_title(kind: Option<Kind>) -> String {
    let title = match kind.unwrap_or(Kind::Scene) {
        Kind::Scene => "Scene",
        Kind::Video => "Video",
        Kind::Web => "Web",
        Kind::Preset => "Preset",
    };
    return tr(title);
}

pub fn meta(kind: Option<Kind>, subscriptions: u64) -> String {
    return format!("{} · {}", kind_title(kind), subscribers(subscriptions));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_follows_the_mockup_units() {
        assert_eq!(compact(950), "950");
        assert_eq!(compact(1000), "1.0K");
        assert_eq!(compact(14_560), "14.6K");
        assert_eq!(compact(2_735_226), "2.7M");
    }

    #[test]
    fn sizes_keep_one_decimal_only_for_small_items() {
        assert_eq!(megabytes(644_967), "0.6 MB");
        assert_eq!(megabytes(114_773_033), "115 MB");
        assert_eq!(megabytes(1_064_049_662), "1064 MB");
    }

    #[test]
    fn stars_mark_unrated_items() {
        assert_eq!(stars(-1, 0), "Not rated");
        assert_eq!(stars(0, 10), "Not rated");
        assert_eq!(stars(4, 271), "★★★★ (271)");
        assert_eq!(stars(5, 398), "★★★★★ (398)");
        assert_eq!(rating(None, None), "Not rated");
        assert_eq!(rating(Some(5), Some(0)), "Not rated");
        assert_eq!(rating(Some(5), Some(12)), "★★★★★ (12)");
    }

    #[test]
    fn progress_percent_is_bounded() {
        assert_eq!(percent(0, 100), 0);
        assert_eq!(percent(62, 100), 62);
        assert_eq!(percent(100, 100), 100);
        assert_eq!(percent(5, 0), 0);
        assert_eq!(percent(150, 100), 100);
    }
}
