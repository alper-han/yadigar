fn main() {
    glib_build_tools::compile_resources(
        &["data"],
        "data/yadigar.gresource.xml",
        "yadigar.gresource",
    );
}
