//! Browser controls for the native compiled distribution form. Assignment,
//! eligibility and coefficient calculations still run in the stored KS.
pub fn adapt(mut html: String, object: &str) -> String {
    if !object.eq_ignore_ascii_case("Raspred_Del_Auto")
        || !html.contains("function showSelect(")
        || !html.contains("p27.names")
    {
        return html;
    }
    let patch = concat!(
        "\n<script>\n",
        include_str!("distribution_browser.js"),
        "\n</script>\n"
    );
    let end = html
        .to_ascii_lowercase()
        .rfind("</body>")
        .unwrap_or(html.len());
    html.insert_str(end, patch);
    html
}
