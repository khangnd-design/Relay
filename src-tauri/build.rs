use std::{fs, path::PathBuf};
fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let frontend = root.join("frontend");
    println!("cargo:rerun-if-changed={}", frontend.display());
    let mut html = fs::read_to_string(frontend.join("index.html"))
        .unwrap()
        .replace("%%theme%%", "dark");
    for file in [
        "style.css",
        "transcript.css",
        "flow.css",
        "shell.css",
        "icons.js",
        "transcript.js",
        "app.js",
    ] {
        html = html.replace(
            &format!("%%{file}%%"),
            &fs::read_to_string(frontend.join(file)).unwrap(),
        );
    }
    for file in ["flow.js", "inspector.js"] {
        html = html.replace(
            &format!("/*%%{file}%%*/"),
            &fs::read_to_string(frontend.join(file)).unwrap(),
        );
    }
    let transport = fs::read_to_string(frontend.join("transport.js")).unwrap();
    html = html.replace("<body>", &format!("<body><script>{transport}</script>"));
    // Tauri IPC needs its local endpoint in the otherwise offline page policy.
    html = html.replace(
        "img-src data:;",
        "img-src data:; connect-src ipc: http://ipc.localhost;",
    );
    let out = root.join("build/frontend");
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("index.html"), html).unwrap();
    tauri_build::build();
}
