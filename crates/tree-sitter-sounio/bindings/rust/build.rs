fn main() {
    let src_dir = std::path::Path::new("src");

    let mut c_config = cc::Build::new();
    c_config.std("c11").include(src_dir);

    // Asked of the compiler for the target; `cfg(target_env)` here would
    // describe the host that runs this script.
    if c_config.get_compiler().is_like_msvc() {
        c_config.flag("-utf-8");
    }

    for file in ["parser.c", "scanner.c"] {
        let path = src_dir.join(file);
        c_config.file(&path);
        println!("cargo:rerun-if-changed={}", path.display());
    }

    c_config.compile("tree-sitter-sounio");
}
