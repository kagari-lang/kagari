mod header;

use csbindgen::Builder;
use quote::{ToTokens, quote};
use std::{env, fs, path::Path, process::Command};
use syn::{
    Item, Type, Visibility, parse_file, parse_quote,
    visit_mut::{self, VisitMut},
};

struct AbiTypes;

impl VisitMut for AbiTypes {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        // The CLR default bool is four bytes; the C ABI uses one, including bool*.
        if matches!(ty, Type::Path(path) if path.path.is_ident("bool")) {
            *ty = parse_quote!(u8);
        } else {
            visit_mut::visit_type_mut(self, ty);
        }
    }
}

fn sources(dir: &Path, text: &mut String) {
    let mut paths: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            sources(&path, text);
        } else if path.extension().is_some_and(|e| e == "rs") {
            for mut item in parse_file(&fs::read_to_string(path).unwrap())
                .unwrap()
                .items
            {
                AbiTypes.visit_item_mut(&mut item);
                let tokens = match &item {
                    Item::Fn(f)
                        if f.sig.abi.is_some()
                            && f.sig.ident != "kagari_test_panic"
                            && matches!(f.vis, Visibility::Public(_)) =>
                    {
                        let sig = &f.sig;
                        assert!(
                            f.attrs
                                .iter()
                                .any(|a| a.to_token_stream().to_string().contains("no_mangle"))
                        );
                        quote!(#[no_mangle] pub #sig {})
                    }
                    Item::Struct(s) if matches!(s.vis, Visibility::Public(_)) => {
                        let name = &s.ident;
                        if s.attrs.iter().any(|a| a.path().is_ident("repr")) {
                            item.to_token_stream()
                        } else {
                            quote!(#[repr(C)] pub struct #name {})
                        }
                    }
                    Item::Type(t) if matches!(t.vis, Visibility::Public(_)) => {
                        item.to_token_stream()
                    }
                    Item::Union(u) if matches!(u.vis, Visibility::Public(_)) => {
                        item.to_token_stream()
                    }

                    _ => continue,
                };
                text.push_str(&tokens.to_string());
                text.push('\n');
            }
        }
    }
}

fn normalized(text: &str) -> String {
    text.replace("\r\n", "\n")
}

fn main() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let root = here.join("../..");
    let capi = root.join("crates/kagari-capi");
    let output = Command::new("cbindgen")
        .current_dir(&root)
        .args([
            "--config",
            "crates/kagari-capi/cbindgen.toml",
            "--crate",
            "kagari-capi",
        ])
        .output()
        .expect("install cbindgen 0.29.4");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let header = normalized(&fs::read_to_string(capi.join("include/kagari.h")).unwrap());
    assert!(
        header == normalized(&String::from_utf8(output.stdout).unwrap()),
        "stale kagari.h"
    );
    let scratch = root.join("target/bindings/bindgen");
    fs::create_dir_all(&scratch).unwrap();
    let mut text = String::new();
    sources(&capi.join("src"), &mut text);
    let input = scratch.join("abi.rs");
    fs::write(&input, text.replace("r#as", "payload")).unwrap();
    let cs = scratch.join("NativeMethods.g.cs");
    Builder::default()
        .input_extern_file(input)
        .csharp_namespace("Kagari.Native")
        .csharp_class_accessibility("public")
        .csharp_dll_name("kagari_capi")
        .generate_csharp_file(&cs)
        .unwrap();
    let generated = normalized(&fs::read_to_string(cs).unwrap()).replace(
        "const string __DllName",
        &format!("{}const string __DllName", header::constants(&header)),
    );
    let count = header::verify(&header, &generated);
    let dest = here.join("Kagari.Native/NativeMethods.g.cs");
    if env::args().nth(1).as_deref() == Some("--write") {
        fs::write(dest, generated).unwrap();
    } else {
        assert!(
            normalized(&fs::read_to_string(dest).unwrap()) == generated,
            "stale P/Invoke; regenerate with --write"
        );
    }
    println!("{count} C signatures verified");
}
