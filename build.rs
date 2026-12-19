//! Compiles the browser's script, `browser/*.ts`, into `OUT_DIR/*.js`, which
//! the binary embeds. Only the types are removed: the script is written in
//! erasable TypeScript for the browsers it runs in, so nothing is lowered or
//! minified. tsc typechecks it (`mise run js`); this only strips, as koan's does.

use std::path::Path;

use oxc::allocator::Allocator;
use oxc::codegen::{Codegen, CodegenOptions, IndentChar};
use oxc::diagnostics::OxcDiagnostic;
use oxc::parser::Parser;
use oxc::semantic::SemanticBuilder;
use oxc::span::SourceType;
use oxc::transformer::{TransformOptions, Transformer};

fn main() {
    let src = Path::new("browser");
    let out = std::env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    println!("cargo:rerun-if-changed=app/effects/src");
    let wasm = Path::new(&out).join("effects.wasm");
    let compiled = std::process::Command::new(std::env::var_os("RUSTC").unwrap())
        .args([
            "--edition=2024",
            "--crate-type=cdylib",
            "--target=wasm32-unknown-unknown",
            "-Copt-level=s",
            "-Cpanic=abort",
            "-Cstrip=symbols",
            "app/effects/src/lib.rs",
            "-o",
        ])
        .arg(&wasm)
        .status()
        .expect("run rustc for the browser filters");
    assert!(
        compiled.success(),
        "install the browser target with rustup target add wasm32-unknown-unknown"
    );
    println!("cargo:rerun-if-changed=browser");
    let mut names: Vec<_> = std::fs::read_dir(src)
        .expect("browser/ is readable")
        .map(|e| {
            e.expect("browser/ is readable")
                .file_name()
                .into_string()
                .expect("UTF-8 names")
        })
        .filter(|n| n.ends_with(".ts") && !n.ends_with(".d.ts"))
        .collect();
    names.sort();
    for name in names {
        let path = src.join(&name);
        println!("cargo:rerun-if-changed={}", path.display());
        let ts = std::fs::read_to_string(&path).expect("a script is readable");
        let js = strip(&path, &ts).unwrap_or_else(|e| panic!("{e}"));
        let js = if name == "effects.ts" {
            use base64::Engine as _;
            let encoded =
                base64::engine::general_purpose::STANDARD.encode(std::fs::read(&wasm).unwrap());
            js.replace("__DITHER_WASM__", &encoded)
        } else {
            js
        };
        std::fs::write(Path::new(&out).join(name.replace(".ts", ".js")), js)
            .expect("OUT_DIR is writable");
    }
}

fn strip(path: &Path, ts: &str) -> Result<String, String> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, ts, SourceType::ts().with_module(true)).parse();
    report(path, ts, &parsed.diagnostics)?;
    let mut program = parsed.program;
    let scoping = SemanticBuilder::new()
        .build(&program)
        .semantic
        .into_scoping();
    let transformed = Transformer::new(&allocator, path, &TransformOptions::default())
        .build_with_scoping(scoping, &mut program);
    report(path, ts, &transformed.diagnostics)?;
    let options = CodegenOptions {
        indent_char: IndentChar::Space,
        indent_width: 2,
        ..CodegenOptions::default()
    };
    Ok(Codegen::new().with_options(options).build(&program).code)
}

/// The errors as `path:line:column: message`, one per line.
fn report(path: &Path, ts: &str, errors: &[OxcDiagnostic]) -> Result<(), String> {
    if errors.is_empty() {
        return Ok(());
    }
    let lines = errors.iter().map(|e| {
        let at = e.labels.first().map_or(0, |l| l.offset() as usize);
        let before = &ts[..at.min(ts.len())];
        let line = before.matches('\n').count() + 1;
        // In characters, as an editor counts them, not bytes.
        let column = before[before.rfind('\n').map_or(0, |i| i + 1)..]
            .chars()
            .count()
            + 1;
        format!("{}:{line}:{column}: {e}", path.display())
    });
    Err(lines.collect::<Vec<_>>().join("\n"))
}
