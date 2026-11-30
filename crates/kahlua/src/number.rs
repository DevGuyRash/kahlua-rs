/// An upper bound on the UTF-16 units a number prints as: Java's longest `Double.toString` output
/// is `-1.2345678901234567E-308`, 24 units, and Kahlua's long form is shorter still.
pub(crate) const MAX_NUMBER_UNITS: usize = 32;

// Temporary stand-ins until kahlua-java supplies Java's floating-point text conversions.
pub(crate) fn number_to_string(n: f64) -> String {
    if n.is_nan() {
        "nan".into()
    } else if n.is_infinite() {
        if n.is_sign_negative() { "-inf" } else { "inf" }.into()
    } else if n.fract() == 0.0 && n.abs() < 1e14 {
        (n as i64).to_string()
    } else {
        n.to_string()
    }
}

pub(crate) fn parse_number(text: &str, radix: u32) -> Option<f64> {
    let parsed = if radix == 10 {
        text.trim().parse().ok()
    } else {
        i32::from_str_radix(text, radix).ok().map(f64::from)
    };
    parsed.or_else(|| {
        let lower = text.to_ascii_lowercase();
        if lower.ends_with("nan") {
            Some(f64::NAN)
        } else if lower.ends_with("inf") {
            Some(if lower.starts_with('-') {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            })
        } else {
            None
        }
    })
}
