//! Validación común para las publicaciones de Ixtli.

pub(crate) const CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);
pub(crate) const RELEASE_URL: &str = "https://github.com/xaw624/ixtli/releases";
pub(crate) const MAX_INSTALLER_SIZE: u64 = 128 * 1024 * 1024;

pub(crate) fn digest(value: &str) -> Option<&str> {
    let hex = value.strip_prefix("sha256:")?;
    (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then_some(hex)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Version([u32; 3]);

impl Version {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        let mut segments = value.split('.');
        let mut numbers = [0; 3];
        for number in &mut numbers {
            let part = segments.next()?;
            if !part.bytes().all(|byte| byte.is_ascii_digit()) || (part.len() > 1 && part.starts_with('0')) {
                return None;
            }
            *number = part.parse().ok()?;
        }
        segments.next().is_none().then_some(Self(numbers))
    }
}
