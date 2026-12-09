//! TEXT and QR reading domain types, QR payload parsing, and page luminance
//! classification for smart text highlights.

use crate::markup::Rect;

#[derive(Debug, Clone, PartialEq)]
pub struct WordBox {
    pub text: String,
    pub rect: (f32, f32, f32, f32),
    pub line: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadKind {
    Text,
    Qr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadAnswer {
    Text(String),
    Qr(Vec<String>),
    Nothing,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrContent {
    Link { url: String, host: String },
    Wifi { ssid: String, password: String },
    Email(String),
    Phone(String),
    Text(String),
}

impl QrContent {
    pub fn of(raw: &str) -> QrContent {
        let t = raw.trim();
        let lower = t.to_ascii_lowercase();
        if let Some(host) = web_host(t) {
            return QrContent::Link {
                url: t.to_owned(),
                host,
            };
        }
        if lower.starts_with("wifi:") {
            let fields = wifi_fields(&t[5..]);
            let get = |k: &str| {
                fields
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(k))
                    .map(|(_, v)| v.clone())
            };
            if let Some(ssid) = get("S") {
                return QrContent::Wifi {
                    ssid,
                    password: get("P").unwrap_or_default(),
                };
            }
        }
        if lower.starts_with("mailto:") {
            let addr = t[7..].split('?').next().unwrap_or("").trim();
            if !addr.is_empty() {
                return QrContent::Email(addr.to_owned());
            }
        }
        if lower.starts_with("tel:") {
            let num = t[4..].trim();
            if !num.is_empty() {
                return QrContent::Phone(num.to_owned());
            }
        }
        QrContent::Text(raw.to_owned())
    }

    pub fn clipboard_text(&self) -> String {
        match self {
            QrContent::Link { url, .. } => url.clone(),
            QrContent::Wifi { ssid, password } if password.is_empty() => ssid.clone(),
            QrContent::Wifi { password, .. } => password.clone(),
            QrContent::Email(a) | QrContent::Phone(a) | QrContent::Text(a) => a.clone(),
        }
    }

    pub fn copied_notice(&self) -> String {
        match self {
            QrContent::Link { host, .. } => format!("Copied link to {}", for_pill(host)),
            QrContent::Wifi { ssid, password } if password.is_empty() => {
                format!("Copied Wi-Fi name {}", for_pill(ssid))
            }
            QrContent::Wifi { ssid, .. } => {
                format!("Copied Wi-Fi password for {}", for_pill(ssid))
            }
            QrContent::Email(_) => "Copied email address".to_owned(),
            QrContent::Phone(_) => "Copied phone number".to_owned(),
            QrContent::Text(_) => "Copied QR code text".to_owned(),
        }
    }
}

fn web_host(t: &str) -> Option<String> {
    let lower = t.to_ascii_lowercase();
    let rest = ["https://", "http://"]
        .iter()
        .find_map(|p| lower.strip_prefix(p))?;
    if t.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    let host = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    (!host.is_empty()).then(|| host.to_owned())
}

fn wifi_fields(body: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut field = String::new();
    let mut chars = body.chars();
    let mut push = |f: &mut String| {
        if let Some((k, v)) = f.split_once(':') {
            let v = v
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(v);
            out.push((k.to_owned(), v.to_owned()));
        }
        f.clear();
    };
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(n) = chars.next() {
                    field.push(if n == ':' { '\u{1}' } else { n });
                }
            }
            ';' => push(&mut field),
            _ => field.push(c),
        }
    }
    push(&mut field);
    out.into_iter()
        .map(|(k, v)| (k, v.replace('\u{1}', ":")))
        .collect()
}

fn for_pill(s: &str) -> String {
    const MAX: usize = 28;
    let ascii: String = s
        .chars()
        .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
        .collect();
    if ascii.chars().count() <= MAX {
        return ascii;
    }
    let cut: String = ascii.chars().take(MAX - 3).collect();
    format!("{cut}...")
}

impl ReadAnswer {
    pub fn clipboard_text(&self) -> Option<String> {
        match self {
            ReadAnswer::Text(t) => Some(t.clone()),
            ReadAnswer::Qr(codes) if codes.len() == 1 => {
                Some(QrContent::of(&codes[0]).clipboard_text())
            }
            ReadAnswer::Qr(codes) => Some(codes.join("\n")),
            _ => None,
        }
    }

    pub fn link_to_open(&self, open_links: bool) -> Option<(String, String)> {
        let ReadAnswer::Qr(codes) = self else {
            return None;
        };
        if !open_links || codes.len() != 1 {
            return None;
        }
        match QrContent::of(&codes[0]) {
            QrContent::Link { url, host } => Some((url, host)),
            _ => None,
        }
    }

    pub fn notice(&self, kind: ReadKind) -> String {
        match (self, kind) {
            (ReadAnswer::Text(t), _) => match t.lines().count() {
                1 => "Copied 1 line of text".to_owned(),
                n => format!("Copied {n} lines of text"),
            },
            (ReadAnswer::Qr(c), _) if c.len() > 1 => format!("Copied {} QR codes", c.len()),
            (ReadAnswer::Qr(c), _) => QrContent::of(&c[0]).copied_notice(),
            (ReadAnswer::Nothing, ReadKind::Text) => "No text found there".to_owned(),
            (ReadAnswer::Nothing, ReadKind::Qr) => "No QR code found there".to_owned(),
            (ReadAnswer::Failed(_), _) => "Couldn't read it".to_owned(),
        }
    }
}

pub fn opened_notice(host: &str) -> String {
    format!("Opened {}", for_pill(host))
}

pub fn is_light_region(rgba: &[u8], width: u32, height: u32, rect: Rect) -> bool {
    if width == 0 || height == 0 {
        return true;
    }
    let w = width as i32;
    let h = height as i32;
    let x0 = (rect.x.floor() as i32).clamp(0, w - 1);
    let y0 = (rect.y.floor() as i32).clamp(0, h - 1);
    let x1 = ((rect.x + rect.w).ceil() as i32).clamp(x0, w - 1);
    let y1 = ((rect.y + rect.h).ceil() as i32).clamp(y0, h - 1);
    let step = (((x1 - x0 + 1) * (y1 - y0 + 1)) as f32 / 400.0)
        .sqrt()
        .max(1.0) as usize;
    let mut sum = 0.0f32;
    let mut count = 0u32;
    for y in (y0..=y1).step_by(step) {
        for x in (x0..=x1).step_by(step) {
            let idx = ((y as usize) * (width as usize) + (x as usize)) * 4;
            if idx + 3 >= rgba.len() {
                continue;
            }
            sum += 0.299 * rgba[idx] as f32
                + 0.587 * rgba[idx + 1] as f32
                + 0.114 * rgba[idx + 2] as f32;
            count += 1;
        }
    }
    count == 0 || (sum / count as f32) >= 110.0
}

pub fn otsu_threshold(luma: &[u8]) -> u8 {
    if luma.is_empty() {
        return 128;
    }
    let mut hist = [0u32; 256];
    for &v in luma {
        hist[v as usize] += 1;
    }
    let total = luma.len() as f64;
    let mut total_sum = 0.0f64;
    for (i, &c) in hist.iter().enumerate() {
        total_sum += i as f64 * c as f64;
    }
    let (mut bg_weight, mut bg_sum, mut best_var, mut best_t) = (0.0f64, 0.0f64, -1.0f64, 128u8);
    for (t, &count) in hist.iter().enumerate() {
        bg_weight += count as f64;
        if bg_weight == 0.0 {
            continue;
        }
        let fg_weight = total - bg_weight;
        if fg_weight == 0.0 {
            break;
        }
        bg_sum += t as f64 * count as f64;
        let bg_mean = bg_sum / bg_weight;
        let fg_mean = (total_sum - bg_sum) / fg_weight;
        let between = bg_weight * fg_weight * (bg_mean - fg_mean).powi(2);
        if between > best_var {
            best_var = between;
            best_t = t as u8;
        }
    }
    best_t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_say_what_was_copied() {
        assert_eq!(
            ReadAnswer::Text("a\nb".into()).notice(ReadKind::Text),
            "Copied 2 lines of text"
        );
        assert_eq!(
            ReadAnswer::Text("a".into()).notice(ReadKind::Text),
            "Copied 1 line of text"
        );
        assert_eq!(
            ReadAnswer::Qr(vec!["x".into()]).notice(ReadKind::Qr),
            "Copied QR code text"
        );
        assert_eq!(
            ReadAnswer::Nothing.notice(ReadKind::Qr),
            "No QR code found there"
        );
        assert_eq!(ReadAnswer::Nothing.clipboard_text(), None);
        assert_eq!(
            ReadAnswer::Qr(vec!["a".into(), "b".into()])
                .clipboard_text()
                .as_deref(),
            Some("a\nb")
        );
    }

    #[test]
    fn a_qr_code_says_what_it_held() {
        let one = |s: &str| ReadAnswer::Qr(vec![s.to_owned()]);
        let link = one("https://user@GitHub.com:443/winters27/flashrail?x=1");
        assert_eq!(link.notice(ReadKind::Qr), "Copied link to github.com");
        assert_eq!(
            link.clipboard_text().as_deref(),
            Some("https://user@GitHub.com:443/winters27/flashrail?x=1")
        );
        let wifi = one(r#"WIFI:T:WPA;S:Home\;Net;P:"pa\:ss";;"#);
        assert_eq!(
            wifi.notice(ReadKind::Qr),
            "Copied Wi-Fi password for Home;Net"
        );
        assert_eq!(wifi.clipboard_text().as_deref(), Some("pa:ss"));
        let open_wifi = one("WIFI:S:Cafe;T:nopass;;");
        assert_eq!(open_wifi.notice(ReadKind::Qr), "Copied Wi-Fi name Cafe");
        assert_eq!(open_wifi.clipboard_text().as_deref(), Some("Cafe"));
        let mail = one("mailto:hi@example.com?subject=Yo");
        assert_eq!(
            (mail.notice(ReadKind::Qr).as_str(), mail.clipboard_text().as_deref()),
            ("Copied email address", Some("hi@example.com"))
        );
        let tel = one("TEL:+1 555 0100");
        assert_eq!(
            (tel.notice(ReadKind::Qr).as_str(), tel.clipboard_text().as_deref()),
            ("Copied phone number", Some("+1 555 0100"))
        );
        let long = one("https://a-really-very-long-subdomain.example-domain.com/");
        assert_eq!(
            long.notice(ReadKind::Qr),
            "Copied link to a-really-very-long-subdom..."
        );
    }

    #[test]
    fn only_a_lone_web_link_is_ever_opened() {
        let one = |s: &str| ReadAnswer::Qr(vec![s.to_owned()]);
        let link = one("https://example.com/a");
        assert_eq!(
            link.link_to_open(true),
            Some(("https://example.com/a".to_owned(), "example.com".to_owned()))
        );
        assert_eq!(link.link_to_open(false), None);
        for s in [
            "javascript:alert(1)",
            "file:///C:/Windows/notepad.exe",
            "ms-settings:display",
            "https://exa mple.com",
            "https://",
            "ftp://example.com",
            "mailto:a@b.c",
        ] {
            assert_eq!(one(s).link_to_open(true), None, "{s}");
        }
        assert_eq!(
            ReadAnswer::Qr(vec!["https://a.com".into(), "https://b.com".into()])
                .link_to_open(true),
            None
        );
        assert_eq!(
            ReadAnswer::Text("https://a.com".into()).link_to_open(true),
            None
        );
        assert_eq!(opened_notice("example.com"), "Opened example.com");
    }

    #[test]
    fn highlight_luma_and_otsu_classify_light_and_dark_pages() {
        let light = vec![240u8; 20 * 20 * 4];
        let dark = vec![20u8; 20 * 20 * 4];
        let r = Rect {
            x: 0.0,
            y: 0.0,
            w: 20.0,
            h: 20.0,
        };
        assert!(is_light_region(&light, 20, 20, r));
        assert!(!is_light_region(&dark, 20, 20, r));

        let mut bimodal = vec![30u8; 100];
        bimodal.extend(std::iter::repeat_n(220u8, 100));
        let t = otsu_threshold(&bimodal);
        assert!((30..220).contains(&t), "unexpected otsu threshold {t}");
    }
}
