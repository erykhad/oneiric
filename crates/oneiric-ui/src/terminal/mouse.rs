//! What a terminal tells a program that asked to hear of the mouse.

use alacritty_terminal::term::TermMode;
use gpui::{Modifiers, MouseButton};

/// Something the mouse did over a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Report {
    Press(MouseButton),
    Release(MouseButton),
    /// Moved, holding this button if any.
    Move(Option<MouseButton>),
    /// The wheel turned a line, up or down.
    Wheel {
        up: bool,
    },
}

/// What to send for `report` over the cell at `column` and `line` (from 0)
/// in `mode`; `None` if the program did not ask for it.
pub(super) fn sequence(
    report: Report,
    column: usize,
    line: usize,
    modifiers: &Modifiers,
    mode: TermMode,
) -> Option<Vec<u8>> {
    let asked = match report {
        Report::Move(None) => mode.contains(TermMode::MOUSE_MOTION),
        Report::Move(Some(_)) => mode.intersects(TermMode::MOUSE_MOTION | TermMode::MOUSE_DRAG),
        _ => mode.intersects(TermMode::MOUSE_MODE),
    };
    if !asked {
        return None;
    }
    let button = |button: MouseButton| match button {
        MouseButton::Left => Some(0),
        MouseButton::Middle => Some(1),
        MouseButton::Right => Some(2),
        MouseButton::Navigate(_) => None,
    };
    let code: u8 = match report {
        Report::Press(pressed) | Report::Release(pressed) => button(pressed)?,
        Report::Move(Some(held)) => 32 + button(held)?,
        Report::Move(None) => 32 + 3,
        Report::Wheel { up } => 64 + u8::from(!up),
    };
    let held = 4 * u8::from(modifiers.shift)
        + 8 * u8::from(modifiers.alt)
        + 16 * u8::from(modifiers.control);
    let released = matches!(report, Report::Release(_));
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if released { 'm' } else { 'M' };
        let text = format!("\x1b[<{};{};{}{end}", code + held, column + 1, line + 1);
        return Some(text.into_bytes());
    }
    // The old way cannot say which button went up, nor name a cell past
    // the 223rd.
    let code = if released { 3 } else { code };
    let cell = |at: usize| u8::try_from(at + 1 + 32).ok();
    let mut bytes = b"\x1b[M".to_vec();
    bytes.push(32 + code + held);
    bytes.push(cell(column)?);
    bytes.push(cell(line)?);
    // Sent as text: only cells that are characters of one byte can be.
    bytes.is_ascii().then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SGR: TermMode = TermMode::SGR_MOUSE.union(TermMode::MOUSE_REPORT_CLICK);

    fn sent(report: Report, mode: TermMode) -> Option<String> {
        let bytes = sequence(report, 4, 9, &Modifiers::default(), mode)?;
        Some(String::from_utf8(bytes).unwrap())
    }

    #[test]
    fn a_program_hears_what_it_asked_for() {
        let press = Report::Press(MouseButton::Left);
        assert_eq!(sent(press, TermMode::empty()), None);
        assert_eq!(sent(press, SGR).as_deref(), Some("\x1b[<0;5;10M"));
        let release = Report::Release(MouseButton::Right);
        assert_eq!(sent(release, SGR).as_deref(), Some("\x1b[<2;5;10m"));
        assert_eq!(
            sent(Report::Wheel { up: false }, SGR).as_deref(),
            Some("\x1b[<65;5;10M")
        );
        let drag = Report::Move(Some(MouseButton::Left));
        assert_eq!(sent(drag, SGR), None);
        assert_eq!(
            sent(drag, SGR | TermMode::MOUSE_DRAG).as_deref(),
            Some("\x1b[<32;5;10M")
        );
        assert_eq!(sent(Report::Move(None), SGR | TermMode::MOUSE_DRAG), None);
        assert_eq!(
            sent(Report::Move(None), SGR | TermMode::MOUSE_MOTION).as_deref(),
            Some("\x1b[<35;5;10M")
        );
        let control = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        assert_eq!(
            sequence(press, 0, 0, &control, SGR).as_deref(),
            Some(b"\x1b[<16;1;1M".as_slice())
        );
    }

    #[test]
    fn the_old_encoding_names_near_cells_only() {
        let mode = TermMode::MOUSE_REPORT_CLICK;
        let press = Report::Press(MouseButton::Left);
        assert_eq!(sent(press, mode).as_deref(), Some("\x1b[M %*"));
        assert_eq!(sequence(press, 300, 0, &Modifiers::default(), mode), None);
    }
}
