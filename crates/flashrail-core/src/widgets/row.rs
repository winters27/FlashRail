//! The widget row under the launcher's search field: twelve units wide, at most four cards, each
//! a whole number of units, at least [`NARROWEST`], together filling the row. Every change to the
//! row goes through here, under the preferences lock, and leaves a row that can be drawn as it is.

use crate::preferences::{RowCard, Widgets};

/// The row's width in units.
pub const UNITS: u8 = 12;

/// The most cards the row holds.
pub const MOST_CARDS: usize = 4;

/// The steps Make Larger and Make Smaller take, Raycast's sizes, smallest first.
pub const SIZES: [u8; 6] = [3, 4, 6, 8, 9, 12];

/// The narrowest a card may be.
pub const NARROWEST: u8 = SIZES[0];

/// What a full row says when somebody asks for a fifth card.
pub const FULL: &str = "The row is full. Remove a widget first.";

/// Flashrail's own cards, by their row ids.
pub const CLOCK: &str = "flashrail:clock";
pub const WORLD_CLOCK: &str = "flashrail:worldclock";
pub const WEATHER: &str = "flashrail:weather";
pub const NOW_PLAYING: &str = "flashrail:nowplaying";

/// The built-in cards with the names `pinned` gives them, and the width each takes when an old
/// file's pins become a row.
const BUILT_IN: [(&str, &str, u8); 4] = [
    (CLOCK, "clock", 3),
    (WORLD_CLOCK, "worldclock", 3),
    (WEATHER, "weather", 6),
    (NOW_PLAYING, "nowplaying", 6),
];

/// The row a fresh install, or an upgrade with nothing pinned, starts with.
pub fn default_row() -> Vec<RowCard> {
    vec![card(CLOCK, 6), card(WEATHER, 6)]
}

fn card(id: &str, units: u8) -> RowCard {
    RowCard {
        id: id.to_string(),
        units,
    }
}

/// A built-in card's id for the name `pinned` lists it under.
pub fn built_in_of_pin(pin: &str) -> Option<&'static str> {
    BUILT_IN
        .iter()
        .find(|(_, old, _)| *old == pin)
        .map(|(id, _, _)| *id)
}

/// The name `pinned` lists a built-in card under.
pub fn pin_of(id: &str) -> Option<&'static str> {
    BUILT_IN
        .iter()
        .find(|(one, _, _)| *one == id)
        .map(|(_, old, _)| *old)
}

/// A card's name, as its action panel's header and Manage Widgets say it.
pub fn title_of(id: &str) -> String {
    match id {
        CLOCK => "Clock".to_string(),
        WORLD_CLOCK => "World Clock".to_string(),
        WEATHER => "Weather".to_string(),
        NOW_PLAYING => "Now Playing".to_string(),
        other => extension_of(other)
            .map(|(_, widget)| widget.replace('-', " "))
            .unwrap_or_else(|| other.to_string()),
    }
}

/// Whether `id` names one of Flashrail's own cards.
pub fn is_built_in(id: &str) -> bool {
    pin_of(id).is_some()
}

/// The extension and widget names an extension card's id carries (`ext:<extension>/<widget>`).
pub fn extension_of(id: &str) -> Option<(&str, &str)> {
    let rest = id.strip_prefix("ext:")?;
    let (extension, widget) = rest.split_once('/')?;
    (!extension.is_empty() && !widget.is_empty() && !widget.contains('/'))
        .then_some((extension, widget))
}

/// Whether `id` is a card id this build can draw or run.
pub fn is_card_id(id: &str) -> bool {
    is_built_in(id) || extension_of(id).is_some()
}

/// The row an old file's pins stand for: each built-in in the order pinned, at its width; with
/// nothing pinned, [`default_row`].
pub fn row_from_pins(pinned: &[String]) -> Vec<RowCard> {
    let cards: Vec<RowCard> = pinned
        .iter()
        .filter_map(|pin| BUILT_IN.iter().find(|(_, old, _)| old == pin))
        .map(|(id, _, units)| card(id, *units))
        .collect();
    if cards.is_empty() {
        default_row()
    } else {
        normalise(&cards)
    }
}

/// `units` as a width a card may take.
fn snapped(units: u8) -> u8 {
    units.clamp(NARROWEST, UNITS)
}

fn total(row: &[RowCard]) -> u8 {
    row.iter().map(|one| one.units).sum()
}

/// One allowed width narrower than `units`, if there is one.
fn narrower(units: u8) -> Option<u8> {
    SIZES.iter().rev().copied().find(|size| *size < units)
}

/// One allowed width wider than `units`, if there is one.
fn wider(units: u8) -> Option<u8> {
    SIZES.iter().copied().find(|size| *size > units)
}

/// Makes the widest card (the rightmost of equals) one unit narrower. False when every card is
/// already at [`NARROWEST`].
fn shrink_widest(row: &mut [RowCard]) -> bool {
    let widest = row
        .iter()
        .enumerate()
        .filter(|(_, one)| one.units > NARROWEST)
        .max_by_key(|(at, one)| (one.units, *at))
        .map(|(at, _)| at);
    match widest {
        Some(at) => {
            row[at].units -= 1;
            true
        }
        None => false,
    }
}

/// Makes the narrowest card (the leftmost of equals) one unit wider.
fn grow_narrowest(row: &mut [RowCard]) {
    if let Some(at) = row
        .iter()
        .enumerate()
        .min_by_key(|(at, one)| (one.units, *at))
        .map(|(at, _)| at)
    {
        row[at].units += 1;
    }
}

/// The row as it may be drawn: cards with ids this build knows, each once (the first kept), each
/// at least [`NARROWEST`], at most four, together exactly as wide as the row (the widest give way
/// when they are over, the narrowest grow when they are short). Never asks which
/// extensions are installed: an uninstalled extension's card keeps its place until the extension
/// returns or is removed.
pub fn normalise(row: &[RowCard]) -> Vec<RowCard> {
    let mut kept: Vec<RowCard> = Vec::with_capacity(MOST_CARDS);
    for one in row {
        if kept.len() == MOST_CARDS {
            break;
        }
        if !is_card_id(&one.id) || kept.iter().any(|seen| seen.id == one.id) {
            continue;
        }
        kept.push(card(&one.id, snapped(one.units)));
    }
    while total(&kept) > UNITS && shrink_widest(&mut kept) {}
    while !kept.is_empty() && total(&kept) < UNITS {
        grow_narrowest(&mut kept);
    }
    kept
}

/// `row` without the extension cards whose widget is not in `installed`.
pub fn pruned(
    row: &[RowCard],
    installed: &[crate::widgets::installed::WidgetRecord],
) -> Vec<RowCard> {
    row.iter()
        .filter(|card| {
            extension_of(&card.id).is_none()
                || crate::widgets::installed::find(installed, &card.id).is_some()
        })
        .cloned()
        .collect()
}

/// The cards that are drawn now: the normalised row without the cards of extensions that are
/// not installed (`installed` answers by extension name). Built-in cards are always drawn.
pub fn drawable(row: &[RowCard], installed: impl Fn(&str) -> bool) -> Vec<RowCard> {
    normalise(row)
        .into_iter()
        .filter(|one| match extension_of(&one.id) {
            Some((extension, _)) => installed(extension),
            None => true,
        })
        .collect()
}

/// What decides whether the row shows: everything but the cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Shown {
    /// The launcher is on screen.
    pub up: bool,
    /// Another window has the focus while dismiss-on-blur is off (compact only).
    pub away: bool,
    /// The launcher is at its root, with no view open.
    pub root: bool,
    /// The search field is empty.
    pub query_empty: bool,
    /// "Show widgets in root search".
    pub in_root: bool,
}

/// Whether the row shows: the launcher up and not away, at its root with nothing typed, widgets
/// in root search on, and at least one card to draw.
pub fn shows(shown: Shown, drawable: &[RowCard]) -> bool {
    shown.up
        && !shown.away
        && shown.root
        && shown.query_empty
        && shown.in_root
        && !drawable.is_empty()
}

/// Why a change to the row was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// A fifth card: [`FULL`].
    Full,
    /// An id this build does not know.
    Unknown,
    /// No such card in the row.
    Absent,
}

impl Refused {
    /// What to tell somebody.
    pub fn sentence(&self) -> &'static str {
        match self {
            Refused::Full => FULL,
            Refused::Unknown => "Flashrail doesn't know that widget.",
            Refused::Absent => "That widget isn't in the row.",
        }
    }
}

/// The row with `id` added at its end. A card already in the row stays where it is. The new card
/// takes an even share of the row, the widest cards giving up a unit at a time to make it. Only a
/// fifth card is refused.
pub fn place(row: &[RowCard], id: &str) -> Result<Vec<RowCard>, Refused> {
    if !is_card_id(id) {
        return Err(Refused::Unknown);
    }
    let mut next = normalise(row);
    if next.iter().any(|one| one.id == id) {
        return Ok(next);
    }
    if next.len() >= MOST_CARDS {
        return Err(Refused::Full);
    }
    let share = (UNITS / (next.len() as u8 + 1)).max(NARROWEST);
    while UNITS - total(&next) < share {
        if !shrink_widest(&mut next) {
            return Err(Refused::Full);
        }
    }
    let free = UNITS - total(&next);
    next.push(card(id, free));
    Ok(normalise(&next))
}

/// The row without `id`, the others growing into its room.
pub fn remove(row: &[RowCard], id: &str) -> Result<Vec<RowCard>, Refused> {
    let next = normalise(row);
    if !next.iter().any(|one| one.id == id) {
        return Err(Refused::Absent);
    }
    let rest: Vec<RowCard> = next.into_iter().filter(|one| one.id != id).collect();
    Ok(normalise(&rest))
}

/// The row with `id` one of [`SIZES`] wider (`larger`) or narrower. The units come from, or go
/// to, its neighbours: the right one first, then the left, then the rest, none narrower than
/// [`NARROWEST`]. Wider takes what the others can spare toward the next size; unchanged when they
/// can spare nothing, or when the card is alone and so already the whole row.
pub fn resize(row: &[RowCard], id: &str, larger: bool) -> Result<Vec<RowCard>, Refused> {
    let mut next = normalise(row);
    let at = next
        .iter()
        .position(|one| one.id == id)
        .ok_or(Refused::Absent)?;
    if next.len() < 2 {
        return Ok(next);
    }
    let order = neighbours(next.len(), at);
    if larger {
        let Some(target) = wider(next[at].units) else {
            return Ok(next);
        };
        for from in order {
            while next[at].units < target && next[from].units > NARROWEST {
                next[from].units -= 1;
                next[at].units += 1;
            }
        }
    } else if let Some(target) = narrower(next[at].units) {
        let freed = next[at].units - target;
        next[at].units = target;
        next[order[0]].units += freed;
    }
    Ok(next)
}

/// The cards other than `at` in a row of `len`, nearest first, the right one before the left.
fn neighbours(len: usize, at: usize) -> Vec<usize> {
    let mut out = Vec::with_capacity(len.saturating_sub(1));
    for step in 1..len {
        if at + step < len {
            out.push(at + step);
        }
        if let Some(left) = at.checked_sub(step) {
            out.push(left);
        }
    }
    out
}

/// The row with the card `id` `units` wide and the card to its right taking the rest of what the
/// two had, neither narrower than [`NARROWEST`]: the gap between them dragged.
pub fn split(row: &[RowCard], id: &str, units: u8) -> Result<Vec<RowCard>, Refused> {
    let mut next = normalise(row);
    let at = next
        .iter()
        .position(|one| one.id == id)
        .filter(|at| at + 1 < next.len())
        .ok_or(Refused::Absent)?;
    let pair = next[at].units + next[at + 1].units;
    let left = units.clamp(NARROWEST, pair - NARROWEST);
    next[at].units = left;
    next[at + 1].units = pair - left;
    Ok(next)
}

/// The row with `id` moved one place left or right; unchanged at either end.
pub fn shift(row: &[RowCard], id: &str, left: bool) -> Result<Vec<RowCard>, Refused> {
    let mut next = normalise(row);
    let at = next
        .iter()
        .position(|one| one.id == id)
        .ok_or(Refused::Absent)?;
    let to = if left {
        at.checked_sub(1)
    } else {
        (at + 1 < next.len()).then_some(at + 1)
    };
    if let Some(to) = to {
        next.swap(at, to);
    }
    Ok(next)
}

/// What a focused card's action panel offers, beyond the card's own actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardAction {
    /// The card's settings.
    Configure,
    MoveLeft,
    MoveRight,
    MakeLarger,
    MakeSmaller,
    Remove,
}

impl CardAction {
    /// The panel's id for it.
    pub fn id(self) -> &'static str {
        match self {
            CardAction::Configure => "flashrail.card.configure",
            CardAction::MoveLeft => "flashrail.card.moveLeft",
            CardAction::MoveRight => "flashrail.card.moveRight",
            CardAction::MakeLarger => "flashrail.card.larger",
            CardAction::MakeSmaller => "flashrail.card.smaller",
            CardAction::Remove => "flashrail.card.remove",
        }
    }

    /// The panel's words for it.
    pub fn title(self) -> &'static str {
        match self {
            CardAction::Configure => "Configure Widget",
            CardAction::MoveLeft => "Move Left",
            CardAction::MoveRight => "Move Right",
            CardAction::MakeLarger => "Make Larger",
            CardAction::MakeSmaller => "Make Smaller",
            CardAction::Remove => "Remove Widget",
        }
    }

    /// The action with this id.
    pub fn of(id: &str) -> Option<CardAction> {
        CardAction::ALL.into_iter().find(|one| one.id() == id)
    }

    const ALL: [CardAction; 6] = [
        CardAction::Configure,
        CardAction::MoveLeft,
        CardAction::MoveRight,
        CardAction::MakeLarger,
        CardAction::MakeSmaller,
        CardAction::Remove,
    ];

    /// The change to the row it makes on the card `id`, for the ones that change the row.
    pub fn change(self, id: &str) -> Option<RowChange> {
        let id = id.to_string();
        match self {
            CardAction::Configure => None,
            CardAction::MoveLeft => Some(RowChange::Shift(id, true)),
            CardAction::MoveRight => Some(RowChange::Shift(id, false)),
            CardAction::MakeLarger => Some(RowChange::Resize(id, true)),
            CardAction::MakeSmaller => Some(RowChange::Resize(id, false)),
            CardAction::Remove => Some(RowChange::Remove(id)),
        }
    }
}

/// The card actions that would do something to the card at `at` in `row` (as drawn): no Move
/// Left on the first, no Make Larger when no wider size fits.
pub fn card_actions(row: &[RowCard], at: usize) -> Vec<CardAction> {
    let Some(card) = row.get(at) else {
        return Vec::new();
    };
    let changes = |action: CardAction| {
        action
            .change(&card.id)
            .is_none_or(|change| change.apply(row).is_ok_and(|next| next != row))
    };
    CardAction::ALL
        .into_iter()
        .filter(|action| changes(*action))
        .collect()
}

/// One change somebody asks of the row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowChange {
    /// [`place`] the card.
    Place(String),
    /// [`remove`] the card.
    Remove(String),
    /// [`resize`] the card, wider when `true`.
    Resize(String, bool),
    /// [`shift`] the card, left when `true`.
    Shift(String, bool),
    /// [`split`] the card and the one to its right, the card this many units wide.
    Split(String, u8),
}

impl RowChange {
    /// The row with this change made.
    pub fn apply(&self, row: &[RowCard]) -> Result<Vec<RowCard>, Refused> {
        match self {
            RowChange::Place(id) => place(row, id),
            RowChange::Remove(id) => remove(row, id),
            RowChange::Resize(id, larger) => resize(row, id, *larger),
            RowChange::Shift(id, left) => shift(row, id, *left),
            RowChange::Split(id, units) => split(row, id, *units),
        }
    }
}

impl Widgets {
    /// The row as saved, or the row its pins stand for when none is saved (a fresh install, a
    /// file from before the row, or a file an older build saved over).
    pub fn row_or_pins(&self) -> Vec<RowCard> {
        match &self.row {
            Some(row) => normalise(row),
            None => row_from_pins(&self.pinned),
        }
    }

    /// Fills in a missing row from the pins, and writes the pins back from the row, so a file
    /// read by this build always holds a row and an older build reading it finds the same
    /// built-in cards pinned.
    pub fn repair_row(&mut self) {
        let row = self.row_or_pins();
        self.set_row(row);
    }

    /// Saves `row` and mirrors its built-in cards into `pinned`, in their order.
    pub fn set_row(&mut self, row: Vec<RowCard>) {
        self.pinned = row
            .iter()
            .filter_map(|one| pin_of(&one.id))
            .map(str::to_string)
            .collect();
        self.row = Some(row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(cards: &[(&str, u8)]) -> Vec<RowCard> {
        cards.iter().map(|(id, units)| card(id, *units)).collect()
    }

    #[test]
    fn pruning_drops_extension_cards_whose_widget_is_gone() {
        let installed = vec![crate::widgets::installed::WidgetRecord {
            id: "ext:pokedex/random".into(),
            ..Default::default()
        }];
        let before = row(&[
            ("flashrail:clock", 3),
            ("ext:pokedex/random", 3),
            ("ext:pokedex/dropped", 3),
            ("ext:github/notifications", 3),
        ]);
        assert_eq!(
            widths(&pruned(&before, &installed)),
            vec![("flashrail:clock".into(), 3), ("ext:pokedex/random".into(), 3)]
        );
    }

    fn widths(row: &[RowCard]) -> Vec<(String, u8)> {
        row.iter().map(|one| (one.id.clone(), one.units)).collect()
    }

    fn named(cards: &[(&str, u8)]) -> Vec<(String, u8)> {
        cards.iter().map(|(id, units)| (id.to_string(), *units)).collect()
    }

    #[test]
    fn the_default_row_is_a_clock_and_the_weather_half_and_half() {
        assert_eq!(widths(&default_row()), named(&[(CLOCK, 6), (WEATHER, 6)]));
    }

    #[test]
    fn normalise_keeps_the_first_of_each_snaps_widths_and_caps_four_cards() {
        let messy = row(&[
            (CLOCK, 5),
            ("nonsense", 3),
            (CLOCK, 3),
            ("ext:pokedex/pokemon-of-the-day", 2),
            ("ext:/x", 3),
            (WEATHER, 13),
            (WORLD_CLOCK, 3),
            ("ext:github/my-pull-requests", 3),
        ]);
        assert_eq!(
            widths(&normalise(&messy)),
            named(&[
                (CLOCK, 3),
                ("ext:pokedex/pokemon-of-the-day", 3),
                (WEATHER, 3),
                (WORLD_CLOCK, 3),
            ]),
            "13 snaps to 12, then the widest gives way until the four fit in twelve"
        );
    }

    #[test]
    fn normalise_leaves_a_row_that_fits_as_it_is() {
        let fits = row(&[(CLOCK, 4), (WEATHER, 8)]);
        assert_eq!(normalise(&fits), fits);
        let odd = row(&[(CLOCK, 5), (WEATHER, 7)]);
        assert_eq!(normalise(&odd), odd, "any whole width from the narrowest up");
    }

    #[test]
    fn a_short_row_fills_the_narrowest_first() {
        assert_eq!(
            widths(&normalise(&row(&[(WEATHER, 4), ("ext:pokedex/pokemon-of-the-day", 6)]))),
            named(&[(WEATHER, 6), ("ext:pokedex/pokemon-of-the-day", 6)])
        );
        assert_eq!(widths(&normalise(&row(&[(CLOCK, 3)]))), named(&[(CLOCK, 12)]));
        assert_eq!(
            widths(&remove(&row(&[(CLOCK, 3), (WEATHER, 3), (WORLD_CLOCK, 6)]), CLOCK).unwrap()),
            named(&[(WEATHER, 6), (WORLD_CLOCK, 6)])
        );
    }

    #[test]
    fn a_dragged_gap_moves_units_between_the_two_cards_beside_it() {
        let start = row(&[(CLOCK, 4), (WEATHER, 4), (WORLD_CLOCK, 4)]);
        assert_eq!(
            widths(&split(&start, WEATHER, 5).unwrap()),
            named(&[(CLOCK, 4), (WEATHER, 5), (WORLD_CLOCK, 3)])
        );
        assert_eq!(
            widths(&split(&start, CLOCK, 1).unwrap()),
            named(&[(CLOCK, 3), (WEATHER, 5), (WORLD_CLOCK, 4)]),
            "never narrower than three"
        );
        assert_eq!(
            widths(&split(&start, CLOCK, 9).unwrap()),
            named(&[(CLOCK, 5), (WEATHER, 3), (WORLD_CLOCK, 4)]),
            "the neighbour keeps three"
        );
        assert_eq!(split(&start, WORLD_CLOCK, 5), Err(Refused::Absent), "nothing to its right");
        assert_eq!(
            RowChange::Split(CLOCK.into(), 6).apply(&start),
            split(&start, CLOCK, 6)
        );
    }

    #[test]
    fn shows_only_with_drawable_cards() {
        let all = Shown {
            up: true,
            away: false,
            root: true,
            query_empty: true,
            in_root: true,
        };
        let installed = |name: &str| name == "pokedex";
        let only_missing = row(&[("ext:github/my-pull-requests", 6)]);
        assert!(drawable(&only_missing, installed).is_empty());
        assert!(
            !shows(all, &drawable(&only_missing, installed)),
            "a stored entry for an extension that is not installed draws nothing"
        );
        let mixed = row(&[("ext:github/my-pull-requests", 6), (CLOCK, 6)]);
        assert!(shows(all, &drawable(&mixed, installed)));
        for off in [
            Shown { up: false, ..all },
            Shown { away: true, ..all },
            Shown { root: false, ..all },
            Shown { query_empty: false, ..all },
            Shown { in_root: false, ..all },
        ] {
            assert!(!shows(off, &drawable(&mixed, installed)), "{off:?}");
        }
    }

    #[test]
    fn placing_on_the_default_row_makes_room() {
        let placed = place(&default_row(), "ext:pokedex/pokemon-of-the-day").expect("room is made");
        assert_eq!(
            widths(&placed),
            named(&[(CLOCK, 4), (WEATHER, 4), ("ext:pokedex/pokemon-of-the-day", 4)]),
            "the widest give up a size each, the rightmost first, until three units are free; \
             the new card takes what is free"
        );
        let again = place(&placed, WORLD_CLOCK).expect("a fourth card fits");
        assert_eq!(widths(&again).len(), 4);
        assert_eq!(total(&again), UNITS);
    }

    #[test]
    fn placing_on_an_empty_row_takes_it_all_and_a_card_placed_twice_stays_put() {
        let placed = place(&[], WEATHER).expect("placed");
        assert_eq!(widths(&placed), named(&[(WEATHER, 12)]));
        let second = place(&placed, CLOCK).expect("placed");
        assert_eq!(widths(&second), named(&[(WEATHER, 6), (CLOCK, 6)]));
        assert_eq!(place(&placed, WEATHER), Ok(placed));
    }

    #[test]
    fn a_full_row_refuses() {
        let full = row(&[(CLOCK, 3), (WEATHER, 3), (WORLD_CLOCK, 3), ("ext:a/b", 3)]);
        assert_eq!(place(&full, "ext:c/d"), Err(Refused::Full));
        assert_eq!(Refused::Full.sentence(), "The row is full. Remove a widget first.");
        assert_eq!(place(&full, "who knows"), Err(Refused::Unknown));
    }

    #[test]
    fn resize_steps_through_the_sizes_trading_with_the_neighbours() {
        let start = row(&[(CLOCK, 3), (WEATHER, 9)]);
        let up = resize(&start, CLOCK, true).expect("in the row");
        assert_eq!(widths(&up), named(&[(CLOCK, 4), (WEATHER, 8)]));
        let up = resize(&up, CLOCK, true).expect("in the row");
        assert_eq!(widths(&up), named(&[(CLOCK, 6), (WEATHER, 6)]));
        let up = resize(&resize(&up, CLOCK, true).unwrap(), CLOCK, true).unwrap();
        assert_eq!(widths(&up), named(&[(CLOCK, 9), (WEATHER, 3)]));
        assert_eq!(resize(&up, CLOCK, true), Ok(up.clone()), "the neighbour can spare nothing");
        let down = resize(&up, CLOCK, false).expect("in the row");
        assert_eq!(widths(&down), named(&[(CLOCK, 8), (WEATHER, 4)]), "the freed unit goes right");
        let last = resize(&down, WEATHER, false).expect("in the row");
        assert_eq!(widths(&last), named(&[(CLOCK, 9), (WEATHER, 3)]), "the last card gives left");
        let alone = row(&[(CLOCK, 12)]);
        assert_eq!(resize(&alone, CLOCK, false), Ok(alone.clone()), "a lone card is the row");
        assert_eq!(resize(&alone, WEATHER, true), Err(Refused::Absent));
    }

    #[test]
    fn shift_moves_one_place_and_stops_at_the_ends() {
        let start = row(&[(CLOCK, 4), (WEATHER, 4), (WORLD_CLOCK, 4)]);
        let left = shift(&start, WEATHER, true).expect("in the row");
        assert_eq!(left[0].id, WEATHER);
        assert_eq!(shift(&left, WEATHER, true), Ok(left.clone()));
        let right = shift(&start, WORLD_CLOCK, false).expect("in the row");
        assert_eq!(right, start);
    }

    #[test]
    fn remove_drops_only_that_card() {
        let start = row(&[(CLOCK, 6), (WEATHER, 6)]);
        assert_eq!(
            widths(&remove(&start, CLOCK).expect("in the row")),
            named(&[(WEATHER, 12)])
        );
        assert_eq!(remove(&start, WORLD_CLOCK), Err(Refused::Absent));
    }

    #[test]
    fn old_pins_become_a_row_in_their_order_at_their_widths() {
        let pins = ["weather", "clock", "worldclock"].map(String::from);
        assert_eq!(
            widths(&row_from_pins(&pins)),
            named(&[(WEATHER, 6), (CLOCK, 3), (WORLD_CLOCK, 3)])
        );
        assert_eq!(row_from_pins(&[]), default_row());
        assert_eq!(row_from_pins(&["gone".to_string()]), default_row());
    }

    #[test]
    fn the_default_widgets_hold_the_default_row_and_its_pins() {
        let widgets = Widgets::default();
        assert_eq!(widgets.row, Some(default_row()));
        assert_eq!(widgets.pinned, ["clock", "weather"]);
        let read: Widgets = serde_json::from_str("{}").expect("parses");
        assert_eq!((read.row, read.pinned.len()), (None, 0), "a file without them holds neither");
    }

    #[test]
    fn the_pins_mirror_the_rows_built_in_cards() {
        let mut widgets = Widgets::default();
        widgets.set_row(row(&[("ext:a/b", 3), (WEATHER, 3), (CLOCK, 6)]));
        assert_eq!(widgets.pinned, ["weather", "clock"]);
    }

    #[test]
    fn a_cards_actions_are_only_the_ones_that_change_it() {
        let start = row(&[(CLOCK, 6), (WEATHER, 6)]);
        assert_eq!(
            card_actions(&start, 0),
            [
                CardAction::Configure,
                CardAction::MoveRight,
                CardAction::MakeLarger,
                CardAction::MakeSmaller,
                CardAction::Remove
            ]
        );
        let alone = normalise(&row(&[(CLOCK, 3)]));
        assert_eq!(
            card_actions(&alone, 0),
            [CardAction::Configure, CardAction::Remove],
            "a lone card fills the row, so it is neither larger nor smaller"
        );
        assert!(card_actions(&alone, 1).is_empty());
        assert_eq!(CardAction::of("flashrail.card.remove"), Some(CardAction::Remove));
    }

    #[test]
    fn extension_ids_carry_their_names() {
        assert_eq!(
            extension_of("ext:pokedex/pokemon-of-the-day"),
            Some(("pokedex", "pokemon-of-the-day"))
        );
        for bad in ["ext:", "ext:a", "ext:a/", "ext:/b", "ext:a/b/c", "pokedex/x"] {
            assert_eq!(extension_of(bad), None, "{bad}");
        }
    }
}
