//! What every moving thing in the pictures stands for, in plain words, and
//! how diskclean knows it.

use super::*;

/// Everything that moves, shines or changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sign {
    Window,
    Shutter,
    Walker,
    Truck,
    Balloon,
    Beam,
    Heat,
    Note,
    Flag,
    Lights,
    Battery,
    Sky,
    Desk,
    Page,
    Tile,
    Core,
    Cart,
    Stick,
    Picture,
    Knock,
    Message,
}

pub(super) const ALL: [Sign; 21] = [
    Sign::Window, Sign::Shutter, Sign::Walker, Sign::Truck, Sign::Balloon, Sign::Beam, Sign::Heat, Sign::Note, Sign::Flag, Sign::Lights, Sign::Battery, Sign::Sky, Sign::Desk, Sign::Page, Sign::Tile, Sign::Core, Sign::Cart, Sign::Stick, Sign::Picture, Sign::Knock, Sign::Message,
];

/// How close it is to the real thing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum How {
    /// macOS tells at the moment it happens.
    Event,
    /// Looked at again and again.
    Sampled,
    /// Counted by the chip or by macOS; only sums are known.
    Counted,
    Measured,
}

impl How {
    fn words(self) -> (&'static str, Color32) {
        match self {
            How::Event => ("as it happens", GREEN),
            How::Sampled => ("looked up often", BLUE),
            How::Counted => ("counted", YELLOW),
            How::Measured => ("measured", PURPLE),
        }
    }
}

pub(super) struct Fact {
    pub what: &'static str,
    /// For a child.
    pub words: &'static str,
    /// Where the number comes from.
    pub source: &'static str,
    pub how: How,
}

impl Sign {
    pub fn fact(self) -> Fact {
        let f = |what, words, source, how| Fact { what, words, source, how };
        match self {
            Sign::Window => f("Lit window", "Somebody in there is working right now.", "CPU time of each process, twice a second", How::Sampled),
            Sign::Shutter => f("Closed shutters", "Things nobody used for a while are packed away to save room.", "Compressed and swapped memory, every 20 seconds", How::Sampled),
            Sign::Walker => f("Walking people", "A program moves in, or goes home. They walk slowly so you can see them; the real ones are much faster.", "Start and quit events from the kernel", How::Event),
            Sign::Truck => f("Truck", "Files are brought from the warehouse, or taken there. Each truck carries the amount written below.", "Bytes that each process read and wrote on disk", How::Counted),
            Sign::Balloon => f("Balloon", "Messages fly to the internet, or arrive from it.", "Bytes that each process sent and got, from nettop, every second", How::Counted),
            Sign::Beam => f("Beam from a roof", "This app is drawing pictures with the graphics chip.", "GPU time of each process", How::Counted),
            Sign::Heat => f("Red glow", "This house makes the Mac warm. Power that goes in comes out as heat.", "Energy of each process, counted by macOS; graphics by GPU time; a guess for programs of macOS", How::Counted),
            Sign::Note => f("Music notes", "This app is playing something: music, a video or a call.", "The sound system of macOS", How::Sampled),
            Sign::Flag => f("Flag", "This is the app you are using.", "The app in front, from macOS", How::Sampled),
            Sign::Lights => f("String of lights", "These two talk with each other. The dots only show the line, not how much is said.", "Pipes, sockets and local connections, every 5 seconds", How::Sampled),
            Sign::Battery => f("Glass tank", "The energy that is left in the battery.", "The battery's own meter", How::Sampled),
            Sign::Sky => f("Sky", "It has the time of day that you have. It turns red when the Mac is hot.", "The clock, and the heat level of macOS", How::Sampled),
            Sign::Desk => f("Worker at a desk", "A program can have many workers. Lamp on means busy, head down means asleep.", "CPU time of each thread, twice a second", How::Sampled),
            Sign::Page => f("Flying pages", "This file is being read, or written, right now.", "The place in each open file, twice a second", How::Sampled),
            Sign::Tile => f("Orange tile", "Something was just changed in this piece of memory.", "How many pages of it were touched, every second", How::Sampled),
            Sign::Core => f("Light over a core", "A worker inside the chip. The higher the light, the busier.", "The chip's own counters, every second", How::Counted),
            Sign::Cart => f("Golden cart", "Data goes from the memory to the chip and back.", "Memory traffic counted by the chip", How::Counted),
            Sign::Stick => f("Blue memory stick", "This much of the desk is full.", "Used memory, from macOS", How::Sampled),
            Sign::Picture => f("Small blue picture", "New pictures travel to the screen. One stands for 30 real ones.", "Frames counted by the display part of the chip", How::Counted),
            Sign::Knock => f("Blinking door", "A part of the Mac knocks because it needs help.", "Interrupts counted by macOS", How::Counted),
            Sign::Message => f("Glowing ball", "What you follow on a journey. It is slowed down thousands of times.", "Clocks around a real key press or a real small test", How::Measured),
        }
    }
}

/// What travels through the town.
impl From<&town::Who> for Sign {
    fn from(w: &town::Who) -> Sign {
        match w {
            town::Who::Truck(_) => Sign::Truck,
            town::Who::Walker(_) => Sign::Walker,
        }
    }
}

const HIDDEN: [&str; 7] = [
    "What is inside your files, messages and web pages. diskclean never reads it.",
    "Which program causes the traffic between memory and chip. The chip only counts the sum.",
    "The inside of programs that belong to macOS or to another user. macOS keeps them private.",
    "The temperature of one app. Sensors only feel parts of the chip, so we show the power each app takes.",
    "What runs inside Docker's virtual machine: it is one big house here.",
    "Programs that live shorter than about a thousandth of a second can be missed.",
    "Single steps of the chip. Billions happen every second.",
];

pub(super) fn window(ctx: &egui::Context, open: &mut bool) {
    if ctx.input_mut(|i| *open && i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        *open = false;
    }
    let high = ctx.content_rect().height() - 140.0;
    egui::Window::new("What is real here?").open(open).collapsible(false).resizable(false).default_width(760.0).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
        ui.label("Everything that moves stands for something that really happened on this Mac. If nothing happens, nothing moves. Houses, people and places are made up so it is easy to see.");
        ui.add_space(6.0);
        egui::ScrollArea::vertical().max_height(high).min_scrolled_height(high).show(ui, |ui| {
            egui::Grid::new("facts").num_columns(3).spacing([16.0, 9.0]).striped(true).show(ui, |ui| {
                for s in ALL {
                    let f = s.fact();
                    let (how, c) = f.how.words();
                    ui.vertical(|ui| {
                        ui.set_width(130.0);
                        ui.label(RichText::new(f.what).strong());
                    });
                    ui.vertical(|ui| {
                        ui.set_width(450.0);
                        ui.label(f.words);
                        ui.label(RichText::new(f.source).small().color(MUTED));
                    });
                    ui.label(RichText::new(how).color(c));
                    ui.end_row();
                }
            });
            ui.add_space(10.0);
            ui.label(RichText::new("What you cannot see here").strong());
            for h in HIDDEN {
                ui.label(format!("•  {h}"));
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_that_moves_has_plain_words_and_a_source() {
        for (i, s) in ALL.iter().enumerate() {
            let f = s.fact();
            assert_eq!(*s as usize, i, "the list is complete and in order");
            assert!(f.what.len() > 2 && f.words.len() > 25 && f.words.ends_with('.') && f.source.len() > 15, "{s:?}");
            // A child reads it: no words from the workshop of a programmer.
            for w in ["process", "thread", "byte", "kernel", "interrupt", "swap", "GPU", "CPU"] {
                assert!(!f.words.contains(w), "{s:?}: {w}");
            }
        }
        assert_eq!(ALL.len(), Sign::Message as usize + 1);
    }

    #[test]
    fn movers_are_explained() {
        assert_eq!(Sign::from(&town::Who::Walker(true)), Sign::Walker);
    }
}
