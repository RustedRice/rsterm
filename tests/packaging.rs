//! What `make install` ships agrees with the code: the terminfo entry
//! `TERM` names, and the man page's flags.

use std::path::Path;
use std::process::Command;
use std::{env, fs};

use rsterm::args::USAGE;
use rsterm::config::Config;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// st.info compiled, then `term_name`'s entry read back with infocmp, so
/// `use=` chains are followed. None when ncurses' tools aren't installed.
fn compiled_entry(term: &str) -> Option<String> {
    let dir = env::temp_dir().join(format!("rsterm-terminfo-{}", std::process::id()));
    let tic = Command::new("tic")
        .args(["-sx", "-o"])
        .arg(&dir)
        .arg(Path::new(ROOT).join("st.info"))
        .output();
    let Ok(tic) = tic else {
        eprintln!("tic not installed, skipping");
        return None;
    };
    assert!(
        tic.status.success(),
        "tic: {}",
        String::from_utf8_lossy(&tic.stderr)
    );
    let infocmp = Command::new("infocmp")
        .args(["-x", "-1", "-A"])
        .arg(&dir)
        .arg(term)
        .output()
        .expect("infocmp");
    fs::remove_dir_all(&dir).unwrap();
    assert!(
        infocmp.status.success(),
        "no terminfo entry for {term} in st.info"
    );
    Some(String::from_utf8(infocmp.stdout).unwrap())
}

#[test]
fn st_info_matches_term_name_and_tabs() {
    let config = Config::default();
    let Some(entry) = compiled_entry(&config.term_name) else {
        return;
    };
    let tabs = format!("it#{},", config.tab_spaces);
    assert!(
        entry.lines().any(|l| l.trim() == tabs),
        "{tabs} not in:\n{entry}"
    );
}

#[test]
fn man_page_documents_every_flag() {
    let man = fs::read_to_string(Path::new(ROOT).join("rsterm.1")).unwrap();
    let options = &man[man.find(".SH OPTIONS").unwrap()..man.find(".SH SHORTCUTS").unwrap()];
    let flags = USAGE
        .split(|c: char| !c.is_ascii_alphabetic() && c != '-')
        .filter_map(|w| w.strip_prefix('-'))
        .flat_map(str::chars);
    for flag in flags {
        assert!(
            options.contains(&format!(".B \\-{flag}\n"))
                || options.contains(&format!(".BI \\-{flag} ")),
            "-{flag} isn't in rsterm.1's OPTIONS"
        );
    }
}
