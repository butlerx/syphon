//! Units of measure, as each format spells them. OTLP uses UCUM codes (`s`,
//! `By`, `{request}`); OpenMetrics and Prometheus use words (`seconds`,
//! `bytes`), which also end the metric's name. A metric keeps its unit as its
//! source gave it; outputs convert.

/// UCUM codes and their OpenMetrics words, after the OpenTelemetry Prometheus
/// exporter.
const UNITS: [(&str, &str); 27] = [
    ("d", "days"),
    ("h", "hours"),
    ("min", "minutes"),
    ("s", "seconds"),
    ("ms", "milliseconds"),
    ("us", "microseconds"),
    ("ns", "nanoseconds"),
    ("By", "bytes"),
    ("KiBy", "kibibytes"),
    ("MiBy", "mebibytes"),
    ("GiBy", "gibibytes"),
    ("TiBy", "tebibytes"),
    ("KBy", "kilobytes"),
    ("MBy", "megabytes"),
    ("GBy", "gigabytes"),
    ("TBy", "terabytes"),
    ("bit", "bits"),
    ("m", "meters"),
    ("V", "volts"),
    ("A", "amperes"),
    ("J", "joules"),
    ("W", "watts"),
    ("g", "grams"),
    ("Cel", "celsius"),
    ("Hz", "hertz"),
    ("1", "ratio"),
    ("%", "percent"),
];

/// The unit as an OpenMetrics word, to end a metric name with: `s` is
/// `seconds`, `By/s` is `bytes_per_second`. Annotations such as `{request}`
/// are dropped, so a unit that is only an annotation has no word.
pub(crate) fn word(unit: &str) -> Option<String> {
    let unit = strip_annotations(unit);
    let word = match unit.split_once('/') {
        Some((top, per)) => match (one_word(top), one_word(per)) {
            (Some(top), Some(per)) => format!("{top}_per_{}", singular(&per)),
            (None, Some(per)) => format!("per_{}", singular(&per)),
            (top, None) => top?,
        },
        None => one_word(&unit)?,
    };
    Some(word)
}

/// The unit as a UCUM code, for OTLP: `seconds` is `s`. A code, or a unit
/// neither format names, is returned as it is.
pub(crate) fn ucum(unit: &str) -> &str {
    UNITS
        .iter()
        .find(|(_, word)| *word == unit)
        .map_or(unit, |(code, _)| code)
}

fn one_word(unit: &str) -> Option<String> {
    let unit = unit.trim();
    if unit.is_empty() {
        return None;
    }
    Some(UNITS.iter().find(|(code, _)| *code == unit).map_or_else(
        || {
            unit.chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect()
        },
        |(_, word)| (*word).to_owned(),
    ))
}

/// `per_second`, not `per_seconds`.
fn singular(word: &str) -> String {
    match word {
        "seconds" | "minutes" | "hours" | "days" => word.trim_end_matches('s').to_owned(),
        word => word.to_owned(),
    }
}

/// The unit without `{...}` annotations.
fn strip_annotations(unit: &str) -> String {
    let mut depth = 0_u32;
    unit.chars()
        .filter(|c| match c {
            '{' => {
                depth += 1;
                false
            }
            '}' => {
                depth = depth.saturating_sub(1);
                false
            }
            _ => depth == 0,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_follow_the_opentelemetry_exporter() {
        assert_eq!(word("s").as_deref(), Some("seconds"));
        assert_eq!(word("By/s").as_deref(), Some("bytes_per_second"));
        assert_eq!(word("{request}/s").as_deref(), Some("per_second"));
        assert_eq!(word("{data_point}"), None);
        assert_eq!(word("seconds").as_deref(), Some("seconds"));
        assert_eq!(word("1").as_deref(), Some("ratio"));
    }

    #[test]
    fn ucum_maps_words_back_to_codes() {
        assert_eq!(ucum("seconds"), "s");
        assert_eq!(ucum("By"), "By");
        assert_eq!(ucum("furlongs"), "furlongs");
    }
}
