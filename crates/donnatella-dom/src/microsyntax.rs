/// Parse the signed decimal prefix of an HTML attribute as a 32-bit integer.
pub fn parse_html_integer(value: &str) -> Option<i32> {
    let value = value.trim_start_matches(['\t', '\n', '\x0C', '\r', ' ']);
    let sign = usize::from(value.starts_with(['+', '-']));
    let digits = value[sign..].bytes().take_while(u8::is_ascii_digit).count();
    value[..sign + digits].parse().ok()
}
