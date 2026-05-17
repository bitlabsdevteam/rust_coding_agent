use similar::TextDiff;

pub fn unified_diff(path: &str, previous: &str, next: &str) -> String {
    let diff = TextDiff::from_lines(previous, next);
    diff.unified_diff()
        .context_radius(3)
        .header("before", &format!("after:{path}"))
        .to_string()
}
