//! Small helpers for numbers, texts and ordering.
use std::cmp::Ordering;

/// At most two decimals, with a comma: 1.50 -> "1,5".
pub fn num(v: f64) -> String {
    format!("{v:.2}").trim_end_matches('0').trim_end_matches('.').replace('.', ",")
}

/// Shortest notation with at most six significant digits.
pub fn short(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    let sci = format!("{v:.5e}");
    let exp: i32 = sci.split_once('e').and_then(|x| x.1.parse().ok()).unwrap_or(0);
    let s = format!("{v:.*}", (5 - exp).max(0) as usize);
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s }
}

/// Like `short`, always with a sign.
pub fn signed(v: f64) -> String {
    format!("{}{}", if v >= 0.0 { "+" } else { "" }, short(v))
}

/// 12345 -> "12.345"
pub fn thousands(v: i64) -> String {
    let s = v.abs().to_string();
    let mut out = String::from(if v < 0 { "-" } else { "" });
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(c);
    }
    out
}

/// Without duplicates, order is kept.
pub fn unique<T: PartialEq>(l: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut out = Vec::new();
    for x in l {
        if !out.contains(&x) {
            out.push(x);
        }
    }
    out
}

/// "a, b und c", without duplicates.
pub fn names<S: AsRef<str>>(l: impl IntoIterator<Item = S>, word: &str) -> String {
    let l = unique(l.into_iter().map(|x| x.as_ref().to_string()));
    match l.split_last() {
        None => String::new(),
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} {word} {last}", rest.join(", ")),
    }
}

/// Removes markup such as <b>…</b>.
pub fn strip_tags(s: &str) -> String {
    let (mut out, mut rest) = (String::new(), s);
    while let Some(a) = rest.find('<') {
        match rest[a + 1..].find('>') {
            Some(n) if n > 0 => {
                out.push_str(&rest[..a]);
                rest = &rest[a + n + 2..];
            }
            _ => {
                out.push_str(&rest[..=a]);
                rest = &rest[a + 1..];
            }
        }
    }
    out + rest
}

pub fn order<T: PartialOrd>(a: &T, b: &T) -> Ordering {
    a.partial_cmp(b).unwrap_or(Ordering::Equal)
}

/// The first of the largest (the standard library would return the last).
pub fn first_max<T, K: PartialOrd>(l: impl IntoIterator<Item = T>, key: impl Fn(&T) -> K) -> Option<T> {
    let mut best: Option<(T, K)> = None;
    for x in l {
        let k = key(&x);
        if best.as_ref().is_none_or(|b| k > b.1) {
            best = Some((x, k));
        }
    }
    best.map(|b| b.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!([num(1.5), num(2.0), num(0.126), num(-3.1)], ["1,5", "2", "0,13", "-3,1"]);
        assert_eq!([short(0.5), short(12.0), signed(7.5), signed(-2.0), short(150.0)], ["0.5", "12", "+7.5", "-2", "150"]);
        assert_eq!([thousands(1234567), thousands(137), thousands(1000)], ["1.234.567", "137", "1.000"]);
    }

    #[test]
    fn words() {
        assert_eq!(names(["a", "b", "a", "c"], "und"), "a, b und c");
        assert_eq!(names(["a"], "und"), "a");
        assert_eq!(strip_tags("a <b>x</b> < 3"), "a x < 3");
        assert_eq!(first_max([(1, 2), (2, 2), (3, 1)], |x| x.1), Some((1, 2)));
    }
}
