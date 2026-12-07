//! Hidden command-line options.

/// `--window-pos=X,Y`: put the window at these physical screen coordinates
/// and skip the saved window state (for smoke tests). The last valid
/// occurrence wins; a malformed value is ignored.
pub fn window_pos<I, S>(args: I) -> Option<(i32, i32)>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut found = None;
    for a in args {
        if let Some(v) = a.as_ref().strip_prefix("--window-pos=")
            && let Some((x, y)) = v.split_once(',')
            && let (Ok(x), Ok(y)) = (x.trim().parse::<i32>(), y.trim().parse::<i32>())
        {
            found = Some((x, y));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_window_pos() {
        assert_eq!(
            window_pos(["app.exe", "--window-pos=640,120"]),
            Some((640, 120))
        );
        assert_eq!(
            window_pos(["app.exe", "--window-pos=-1920,-5"]),
            Some((-1920, -5))
        );
        assert_eq!(window_pos(["app.exe"]), None);
        assert_eq!(window_pos(["app.exe", "--window-pos=640"]), None);
        assert_eq!(window_pos(["app.exe", "--window-pos=a,b"]), None);
        assert_eq!(window_pos(["app.exe", "--window-pos"]), None);
        assert_eq!(
            window_pos(["--window-pos=1,2", "--window-pos=bad", "--window-pos=3,4"]),
            Some((3, 4))
        );
    }
}
