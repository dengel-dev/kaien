//! Shared terminal rendering for Kaien by Dengel.
use std::fmt::Write;
use std::io::{self, IsTerminal};

use clap::builder::styling::{RgbColor, Style, Styles};

use ratatui::style::Color;

pub const LIME: Color = Color::Rgb(201, 242, 39);
pub const INK: Color = Color::Rgb(21, 23, 17);
pub const TEXT: Color = Color::Rgb(242, 244, 235);
pub const MUTED: Color = Color::Rgb(177, 185, 164);
pub const ERROR: Color = Color::Rgb(255, 145, 130);

// Coverage of the two stroked paths in ui/static/favicon.svg, cropped to the
// mark and supersampled 16x at 20x10. Each pair of rows fills one terminal
// cell using a foreground upper half and background lower half.
const COVERAGE: [&[u8; 20]; 10] = [
    b"00000043000043000000",
    b"00000599400599400000",
    b"00006922946922950000",
    b"00079200179100296000",
    b"00798800886800889700",
    b"08800785800885700880",
    b"59200179100189100295",
    b"05922946922946912950",
    b"00499500599400599400",
    b"00034000043000043000",
];

pub const WIDTH: u16 = COVERAGE[0].len() as u16;
pub const HEIGHT: u16 = COVERAGE.len() as u16 / 2;

pub fn interactive() -> bool {
    io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && std::env::var_os("NO_COLOR").is_none()
        && std::env::var("TERM").as_deref() != Ok("dumb")
        && std::env::var("CLICOLOR").as_deref() != Ok("0")
}

fn rgb(color: Color) -> RgbColor {
    let Color::Rgb(r, g, b) = color else {
        unreachable!()
    };
    RgbColor(r, g, b)
}

pub fn styles() -> Styles {
    if !interactive() {
        return Styles::plain();
    }
    let heading = Style::new()
        .bold()
        .fg_color(Some(rgb(INK).into()))
        .bg_color(Some(rgb(LIME).into()));
    Styles::styled()
        .header(heading)
        .usage(heading)
        .error(heading.bg_color(Some(rgb(ERROR).into())))
}

pub fn row(y: u16) -> impl Iterator<Item = (Color, Color)> {
    let shade = |level: u8| {
        let n = u16::from(level - b'0');
        let mix = |a: u8, b: u8| ((u16::from(a) * (9 - n) + u16::from(b) * n) / 9) as u8;
        let (RgbColor(r, g, b), RgbColor(x, y, z)) = (rgb(LIME), rgb(INK));
        Color::Rgb(mix(r, x), mix(g, y), mix(b, z))
    };
    let i = usize::from(y) * 2;
    COVERAGE[i]
        .iter()
        .zip(COVERAGE[i + 1])
        .map(move |(&top, &bottom)| (shade(top), shade(bottom)))
}

fn banner(width: u16, title: &str, detail: &str) -> String {
    let mut out = String::new();
    let width = usize::from(width.min(88));
    let version = concat!("v", env!("CARGO_PKG_VERSION"));
    let wide = width >= 66;
    let labels = ["", "Kaien by Dengel", title, detail, ""];
    for (y, label) in labels.iter().enumerate() {
        write!(out, "{}  ", rgb(LIME).render_bg()).unwrap();
        for (fg, bg) in row(y as u16) {
            write!(out, "{}{}▀", rgb(fg).render_fg(), rgb(bg).render_bg()).unwrap();
        }
        let fg = match y {
            1 => LIME,
            2 => MUTED,
            _ => TEXT,
        };
        let suffix = if y == 1 && wide { version } else { "" };
        let gap = width.saturating_sub(28 + label.len() + suffix.len());
        writeln!(
            out,
            "{}  {}  {}{}{label}{:gap$}\x1b[22m{}{}  \x1b[0m",
            rgb(LIME).render_bg(),
            rgb(INK).render_bg(),
            rgb(fg).render_fg(),
            if y == 1 { "\x1b[1m" } else { "" },
            "",
            rgb(MUTED).render_fg(),
            suffix
        )
        .unwrap();
    }
    out
}

fn size() -> Option<(u16, u16)> {
    interactive()
        .then(|| crossterm::terminal::size().unwrap_or((80, 24)))
        .filter(|&(w, h)| w >= 52 && h >= 16)
}

pub fn setup() -> String {
    size()
        .map(|(w, _)| banner(w, "First-time setup", "Create kaien.toml"))
        .unwrap_or_else(|| "  Kaien by Dengel\n\n  Running setup wizard...\n".into())
}

pub fn approval() {
    if io::stderr().is_terminal() {
        if let Some((w, _)) = size() {
            eprint!("{}", banner(w, "Deployment review", "Check the plan below"));
        }
    }
}

pub fn help_template() -> String {
    const DEFAULT: &str = "{about-with-newline}\n{usage-heading} {usage}\n\n{all-args}";
    let Some((width, height)) = size() else {
        return DEFAULT.into();
    };
    // Only decorate explicit top-level help. In particular, keep the parser's
    // missing-command diagnostics on stderr free of the welcome banner.
    if std::env::args_os().len() != 2
        || !matches!(
            std::env::args_os()
                .nth(1)
                .and_then(|s| s.into_string().ok())
                .as_deref(),
            Some("-h" | "--help" | "help")
        )
    {
        return DEFAULT.into();
    }
    let mut template = banner(
        width,
        if width >= 66 {
            "Deploy containers on your own servers"
        } else {
            "Deploy containers"
        },
        "Usage: kaien <COMMAND>",
    );
    if width < 77 || height < 24 {
        use clap::Subcommand;
        let root = crate::Commands::augment_subcommands(clap::Command::new("kaien"));
        template.push('\n');
        for (i, cmd) in root
            .get_subcommands()
            .filter(|cmd| !cmd.is_hide_set())
            .enumerate()
        {
            if i % 3 == 0 {
                template.push('\n');
            }
            write!(template, "  {:15}", cmd.get_name()).unwrap();
        }
        template.push_str("\n\n  kaien <COMMAND> --help    kaien --version");
    } else if height >= 29 {
        template.push_str("\n{all-args}");
    } else {
        template.push_str("\n{subcommands}\n  -h, --help         -V, --version");
    }
    template
}
