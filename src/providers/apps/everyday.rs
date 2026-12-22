//! Ranking and timing over made-up installs with everyday names.

use super::*;

const EVERYDAY_APPS: &[&str] = &[
    "Firefox",
    "Files",
    "Firmware Manager",
    "Thunderbird",
    "LibreOffice Writer",
    "LibreOffice Calc",
    "LibreOffice Impress",
    "LibreOffice Draw",
    "Terminal",
    "Text Editor",
    "Calculator",
    "Calendar",
    "Camera",
    "Settings",
    "System Monitor",
    "Disks",
    "Document Viewer",
    "Image Viewer",
    "Videos",
    "Music",
    "Archive Manager",
    "Software Center",
    "Screenshot",
    "GIMP",
    "Inkscape",
    "Blender",
    "Steam",
    "Discord",
    "Signal",
    "Slack",
    "Spotify",
    "VLC Media Player",
    "OBS Studio",
    "Visual Studio Code",
    "Chromium",
    "Transmission",
    "Remmina",
    "Fonts",
    "Characters",
    "Contacts",
    "Clocks",
    "Weather",
    "Maps",
    "Notes",
    "Printers",
];

fn installed(names: impl Iterator<Item = String>) -> Apps {
    let apps = names
        .map(|name| {
            let text = format!(
                "[Desktop Entry]\nType=Application\nName={name}\nExec=x\nGenericName=Utility\nKeywords=tool;program;\n"
            );
            let entry = fde::DesktopEntry::from_str(
                PathBuf::from(format!("/x/{name}.desktop")),
                &text,
                None::<&[&str]>,
            )
            .unwrap();
            App::from_entry(&entry, &[], &[]).unwrap()
        })
        .collect();
    Apps::new(apps)
}

/// What each ordinary query puts first: nothing unrelated, typed right or
/// wrong, and nothing at all for words no app has.
#[test]
fn ordinary_queries_put_no_unrelated_app_first() {
    let mut p = installed(EVERYDAY_APPS.iter().map(|n| n.to_string()));
    let mut titles = |typed: &str| {
        let mut items = p.query(typed);
        items.sort_by_key(|i| std::cmp::Reverse(i.score));
        items.into_iter().map(|i| i.title).collect::<Vec<_>>()
    };
    for (typed, first) in [
        ("firefox", Some("Firefox")),
        ("firefix", Some("Firefox")),
        ("fierf", Some("Firefox")),
        ("term", Some("Terminal")),
        ("termnial", Some("Terminal")),
        ("calculater", Some("Calculator")),
        ("calender", Some("Calendar")),
        ("setings", Some("Settings")),
        ("sptoify", Some("Spotify")),
        ("blendr", Some("Blender")),
        ("chromuim", Some("Chromium")),
        ("wheather", Some("Weather")),
        ("discrod", Some("Discord")),
        ("mail", None),
        ("game", None),
        ("work", None),
        ("home", None),
        ("docs", None),
        ("paint", None),
        ("report", None),
        ("photos", None),
        ("budget", None),
        ("code", Some("Visual Studio Code")),
        ("word", None),
        ("excel", None),
        // A strict match: its letters are all there, in order.
        ("chat", Some("Characters")),
        ("player", Some("VLC Media Player")),
        ("shell", None),
    ] {
        let got = titles(typed);
        assert_eq!(got.first().map(String::as_str), first, "{typed}: {got:?}");
    }
}

/// `cargo test --release -- --ignored --nocapture app_search_per_keystroke`.
/// 225 apps: a well-filled desktop.
#[test]
#[ignore]
fn app_search_per_keystroke() {
    // 225 apps: a well-filled desktop.
    let mut p =
        installed((0..5).flat_map(|n| EVERYDAY_APPS.iter().map(move |name| format!("{name} {n}"))));
    let pasted = "the letter ".repeat(1000);
    let t = std::time::Instant::now();
    std::hint::black_box(p.query(&pasted));
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    println!("2,000 pasted words: {ms:.3} ms");
    for typed in [
        "firefix",
        "terminal",
        "libreofice writer",
        "xqzvwkj",
        "what is the best way to write a letter to the editor of a newspaper",
    ] {
        let mut worst = 0.0f64;
        let mut total = 0.0;
        let mut keys = 0;
        for end in 1..=typed.len() {
            let t = std::time::Instant::now();
            for _ in 0..20 {
                std::hint::black_box(p.query(&typed[..end]));
            }
            let ms = t.elapsed().as_secs_f64() * 1000.0 / 20.0;
            worst = worst.max(ms);
            total += ms;
            keys += 1;
        }
        println!(
            "{typed:>18}: mean {:.3} ms, worst {worst:.3} ms per keystroke",
            total / f64::from(keys)
        );
    }
}
