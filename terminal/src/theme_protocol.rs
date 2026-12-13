//! Streaming support for color-scheme queries and palette change reports.

use crate::colors::ColorPalette;
use crate::event::{GpuiEventProxy, TerminalNotifierHandle};
use alacritty_terminal::term::Term;
use alacritty_terminal::vte::{
    Params, Parser, Perform,
    ansi::{Processor, Rgb},
};

#[derive(Default)]
pub(crate) struct ThemeProtocol {
    parser: Parser,
    subscribed: bool,
}

#[derive(Clone, Copy)]
enum Action {
    Set(bool),
    QueryMode,
    QueryTheme,
    QueryColors,
    Reset,
}

#[derive(Default)]
struct Detector {
    action: Option<Action>,
}

impl Perform for Detector {
    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        if ignore {
            return;
        }
        let mut params = params.iter();
        match (action, intermediates) {
            ('h' | 'l', [b'?']) => {
                if params.any(|param| param.first() == Some(&2031)) {
                    self.action = Some(Action::Set(action == 'h'));
                }
            }
            ('p', [b'?', b'$']) => {
                // Alacritty's DECRQM handler only examines the first parameter.
                if params.next().and_then(|param| param.first()) == Some(&2031) {
                    self.action = Some(Action::QueryMode);
                }
            }
            ('n', [b'?']) => {
                if params.next() == Some(&[996][..]) && params.next().is_none() {
                    self.action = Some(Action::QueryTheme);
                }
            }
            _ => {}
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _: bool) {
        let Some((code, values)) = params.split_first() else {
            return;
        };
        let query = match *code {
            b"4" if values.len() % 2 == 0 => {
                // Inspect unique slots after Alacritty dispatches the update. If a
                // sequence sets and queries the same slot, leave ordering to vte.
                let mut seen = [false; 256];
                let mut query = false;
                for pair in values.chunks_exact(2) {
                    let Some(index) = std::str::from_utf8(pair[0])
                        .ok()
                        .and_then(|index| index.parse::<u8>().ok())
                    else {
                        return;
                    };
                    if std::mem::replace(&mut seen[usize::from(index)], true) {
                        return;
                    }
                    query |= pair[1] == b"?";
                }
                query
            }
            b"10" | b"11" | b"12" => values.contains(&b"?".as_slice()),
            _ => false,
        };
        if query {
            self.action = Some(Action::QueryColors);
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], ignore: bool, byte: u8) {
        if !ignore && intermediates.is_empty() && byte == b'c' {
            self.action = Some(Action::Reset);
        }
    }

    fn terminated(&self) -> bool {
        self.action.is_some()
    }
}

impl ThemeProtocol {
    pub(crate) fn advance(
        &mut self,
        processor: &mut Processor,
        term: &mut Term<GpuiEventProxy>,
        notifier: &TerminalNotifierHandle,
        palette: &ColorPalette,
        bytes: &[u8],
    ) {
        let mut offset = 0;
        while offset < bytes.len() {
            let mut detector = Detector::default();
            let count = self
                .parser
                .advance_until_terminated(&mut detector, &bytes[offset..]);
            let end = offset + count;
            if let Some(action) = detector.action {
                // Forward everything before the final byte first. A DECRQM for
                // 2031 is canceled instead of dispatched, preventing Alacritty's
                // unsupported-mode response; all other bytes remain untouched.
                processor.advance(term, &bytes[offset..end - 1]);
                if matches!(action, Action::QueryMode) {
                    processor.advance(term, b"\x18");
                } else if matches!(action, Action::QueryColors) {
                    notifier.defer_color_requests();
                    processor.advance(term, &bytes[end - 1..end]);
                    notifier.flush_color_requests(term.colors());
                } else {
                    processor.advance(term, &bytes[end - 1..end]);
                }
                match action {
                    Action::Set(enabled) => self.subscribed = enabled,
                    Action::QueryMode => notifier.write(if self.subscribed {
                        b"\x1b[?2031;1$y"
                    } else {
                        b"\x1b[?2031;2$y"
                    }),
                    Action::QueryTheme => {
                        let background = term.colors()[257].unwrap_or_else(|| palette.rgb_at(257));
                        notifier.write(theme_report(background));
                    }
                    Action::QueryColors => {}
                    Action::Reset => self.subscribed = false,
                }
            } else {
                processor.advance(term, &bytes[offset..end]);
            }
            offset = end;
        }
    }

    pub(crate) fn palette_changed(&self, notifier: &TerminalNotifierHandle, background: Rgb) {
        if self.subscribed {
            notifier.write(theme_report(background));
        }
    }
}

fn theme_report(background: Rgb) -> &'static [u8] {
    // Use the same perceived brightness convention as common OSC 11 clients.
    let brightness = 299 * u32::from(background.r)
        + 587 * u32::from(background.g)
        + 114 * u32::from(background.b);
    if brightness < 127_500 {
        b"\x1b[?997;1n"
    } else {
        b"\x1b[?997;2n"
    }
}
