//! Searching, and opening what was found.

use crate::state::{now_seconds, CatalogState};
use crate::{browsers, calculator, catalog, files, registry, windowing};

/// What the row offering a conversation back says underneath the question.
///
/// Both halves earn their place. The age is why the row is there at all and
/// why it will not be there for long; the count is what distinguishes a
/// conversation worth returning to from one question that got one answer.
fn said_about(offer: &crate::ai::chat::Offer) -> String {
    let when = if offer.age < 60 {
        "Just now".to_string()
    } else {
        let minutes = offer.age / 60;
        format!(
            "{minutes} minute{} ago",
            if minutes == 1 { "" } else { "s" }
        )
    };

    let replies = offer.replies;
    format!(
        "{when} · {replies} repl{}",
        if replies == 1 { "y" } else { "ies" }
    )
}

/// How many of the last-opened rows lead the root list.
///
/// Five, which is a glance rather than a list. The whole value of this
/// section is that it can be read without reading it; at ten it becomes
/// another thing to search through, and the search field is right there.
const RECENT_ROWS: usize = 5;

/// The heading of a typed root query's rows: one list, whatever each row is (its kind is the
/// label on its right).
pub const RESULTS: &str = "Results";

/// The heading of the rows below a suggestion spliced into that list.
pub const MORE_RESULTS: &str = "More Results";

/// The favorites, in the order they were pinned: each pinned id the index holds now, as a
/// result, less what the person switched off since (a hidden entry, or one an excluded term
/// matches), as the root list leaves it out. What a compact launcher's bar draws as icons;
/// read once a summon and again as the bar closes, and only when the bar shows them.
pub async fn favorites(core: &'static crate::core::Core) -> Vec<registry::SearchResult> {
    let (pinned, excluded, hidden) = {
        let prefs = core.prefs.inner.lock().await;
        (
            prefs.sources.pinned.clone(),
            prefs.sources.excluded.clone(),
            prefs.sources.hidden.clone(),
        )
    };
    let off = registry::Excluded {
        terms: &excluded,
        ids: &hidden,
    };
    let index = core.registry.index();
    pinned
        .iter()
        .filter_map(|id| index.everything().find(|record| record.id == *id))
        .filter(|record| !off.leaves_out(record))
        .cloned()
        .map(registry::SearchResult::from_record)
        .collect()
}

/// The root list, or what matches a query.
pub async fn search_commands(
    core: &'static crate::core::Core,
    query: String,
) -> Result<Vec<registry::SearchResult>, String> {
    let _timing = core.timings.timing("commands");

    // `tag:work` is taken out of the query before ranking and applied after
    // it: the words that are left match as they always did, and only the rows
    // carrying that tag survive. A tag is a `#name` keyword, so a plain word
    // finds a tagged row too; the operator is for wanting only those.
    let (query, tag) = registry::tag_operator(&query);

    let (excluded, hidden, pinned, tone, notes_on) = {
        let prefs = core.prefs.inner.lock().await;
        (
            prefs.sources.excluded.clone(),
            prefs.sources.hidden.clone(),
            prefs.sources.pinned.clone(),
            prefs.emoji.tone,
            // A prototype, off unless somebody has said otherwise. Read here
            // with everything else rather than behind its own lock: a switch
            // that is off has to cost a keystroke a `bool` and no more.
            prefs.general.notes,
        )
    };
    // A snapshot rather than a lock: ranking reads it from beginning to end
    // and nothing else should wait for that.
    let index = core.registry.index();
    let ranking = core.registry.ranking();

    /*
     * The conversation you left, for as long as it is worth offering.
     *
     * Built here and chained into the corpus rather than pushed onto the
     * results, so that it is found by typing like everything else. It has to
     * outlive the search below, which borrows it, which is why it is a
     * binding rather than an expression inside the chain.
     */
    let offered = core
        .chat
        .offer(now_seconds())
        .map(|offer| registry::conversation_record(&offer.id, &offer.title, &said_about(&offer)));

    /*
     * Open windows, ranked in the same pass as everything else.
     *
     * They used to be a second command, appended to the results after the
     * first had already been capped at 120. So on a one or two character query
     * the cap filled with weak command matches and **a window whose title was
     * an exact match landed at row 121**, which is to say nowhere. Two lists
     * concatenated is not a ranking, and the cap is what made it visible.
     *
     * Chained into the same iterator instead, so a window competes on its
     * match class like anything else. Enumeration is Win32 and synchronous,
     * which is why it is cached for a moment: typing eight characters walked
     * every top-level window on the desktop eight times.
     *
     * The switcher is not this. It has its own command and its own order,
     * because an empty query there means "the window you were just in" rather
     * than "the best match for nothing".
     */
    let windows = if query.trim().is_empty() {
        Vec::new()
    } else {
        windowing::recent_records(core)
    };

    // Exclude commands whose view is not drawn natively yet so root search never
    // promises dead-end placeholders like Clipboard History or AI Chat (R1 C1).
    let live_index = index
        .everything()
        .filter(|cmd| crate::launcher::rows::view_of_id(&cmd.id).is_none());

    // Chained, not collected: both sides are borrowed and nothing is copied. The root's own
    // order (SECTION-CS-SORT): every other caller keeps `search_excluding`'s.
    let mut results = registry::search_root(
        live_index.chain(offered.iter()).chain(windows.iter()),
        &query,
        &ranking.frecency,
        &index.aliases,
        now_seconds(),
        registry::SEARCH_LIMIT,
        registry::Excluded {
            terms: &excluded,
            ids: &hidden,
        },
        &pinned,
    );

    if let Some(tag) = &tag {
        results.retain(|hit| registry::tagged(&hit.command, tag));
    }

    // The index's rows of a typed query: those above the line, which `search_root` puts first,
    // and those below it. Every suggestion below is spliced between the two, and the answers go
    // above both, so the two runs are found again by their counts when the rows are filed.
    let typed = !query.trim().is_empty();
    let above_the_line = results
        .iter()
        .take_while(|hit| registry::is_strong(hit.class))
        .count();
    let below_the_line = results.len() - above_the_line;

    /*
     * A switch says which way it is set.
     *
     * Read here rather than carried by the index, because what a switch is set
     * to is a fact about the moment somebody looks at it. Read at all only if
     * one actually matched, so a search that finds no switch costs nothing,
     * and behind a one second cache, because typing "bluetooth" is eight
     * keystrokes and enumerating the radios eight times is eight times too
     * many.
     */
    if results.iter().any(|hit| hit.command.mode == "system") {
        let live = crate::system::live(&core.fresh_live);

        for hit in results.iter_mut() {
            if hit.command.mode == "system" {
                hit.command.toggle = crate::system::toggle_state(&hit.command.entrypoint, &live);
            }
        }
    }

    /*
     * The one row of Flashrail's own that says which way it is set.
     *
     * A switch's state is a fact about the moment somebody looks at it, the
     * same as the Windows switches above, so it is filled in here rather than
     * carried by the index. It costs an atomic load and only when the row
     * actually matched, which is why it is behind the same `any` the switches
     * are: a search that finds no private mode row asks nothing.
     *
     * The id is `registry::PRIVATE_MODE` rather than the string, because the
     * row is built in one file and named in two others and a row that quietly
     * stopped showing its state is exactly what a fourth spelling would buy.
     */
    let private_row = registry::builtin_id(registry::PRIVATE_MODE);
    if results.iter().any(|hit| hit.command.id == private_row) {
        let paused = core.privacy.paused();

        for hit in results.iter_mut() {
            if hit.command.id == private_row {
                hit.command.toggle = Some(paused);
            }
        }
    }

    // The open bindings' switches, read from what the hook answers to now: an atomic and a
    // swap of the chords, and only when one of the rows matched.
    if results
        .iter()
        .any(|hit| registry::is_open_binding(&hit.command.id))
    {
        for hit in results.iter_mut() {
            if registry::is_open_binding(&hit.command.id) {
                hit.command.toggle = Some(open_binding_on(core, &hit.command.id));
            }
        }
    }

    /*
     * Emoji, ranked here rather than fetched by a second round trip.
     *
     * They stay a separate corpus on purpose: two thousand of them beside
     * fifteen hundred real entries would swamp the list, and their names are
     * ordinary words, so ranking them together would put a smiley in the
     * middle of every search anybody types. Only plainly named ones are
     * offered, and only a few.
     *
     * What changed is who asks. The window used to make a second invoke per
     * keystroke and splice the answer in itself, which meant the placement
     * rule lived in TypeScript and the list was rebuilt twice for one
     * keystroke.
     */
    let inline = inline_emoji(&query, &index, &ranking, &core.emoji, tone);
    splice_suggestions(&mut results, inline);

    /*
     * What is playing, when the query is one of the words that asks for it.
     *
     * `media::matched` holds the gate and is handed the reading rather than
     * taking it: the machine is not asked anything unless the query was
     * exactly one of nine words. So a keystroke that is not one of them costs
     * a trim and a lookup in a list of nine, and the WinRT call that fetches a
     * session manager and a track title never happens. That is the whole of
     * this item's "costs nothing when not matched", and `media`'s own tests
     * prove it by counting the readings a hundred non-matching queries take.
     *
     * Spliced rather than put at the top. "play" is a word somebody types on
     * the way to Play Store, and this is the same placement the emoji
     * suggestions use: below anything that is a strong match for what was
     * typed, above everything that merely contains the letters. With nothing
     * else matching at all, which is what "pause" usually looks like, that is
     * the top.
     *
     * Nothing playing answers `None`, and `splice_suggestions` draws nothing
     * for an empty list. A machine with no media session gets no row rather
     * than an empty one.
     */
    let playing = crate::media::matched(&query, || crate::media::now(&core.fresh_media));

    splice_suggestions(
        &mut results,
        playing
            .iter()
            .map(registry::now_playing_record)
            .collect::<Vec<_>>(),
    );

    /*
     * The terminals this machine has, and the profiles inside them.
     *
     * Behind the same shape of gate: the first word of the query, exactly, and
     * `matched` is handed the reading rather than taking it, so a keystroke
     * that is not one of six words never opens Terminal's settings file or
     * touches the registry.
     *
     * A minute of cache, because what it answers changes when somebody edits
     * Terminal's settings or installs a distribution and neither happens while
     * they are typing.
     *
     * These are spliced rather than put on top for the reason the media row
     * is: "terminal" is a word somebody types on the way to a program called
     * Terminal, and a row that stole Enter from it would be the launcher
     * arguing with them.
     */
    let profiles = crate::terminals::matched(&query, || crate::terminals::now(core));

    splice_suggestions(
        &mut results,
        profiles
            .iter()
            .map(registry::terminal_record)
            .collect::<Vec<_>>(),
    );

    /*
     * What has been opened recently, out of every application's jump list.
     *
     * The same gate the media row has and for the same reason: `matched` holds
     * it and is handed both readings rather than taking them, so a keystroke
     * whose first word is not one of three never opens a file. Two hundred and
     * seven jump lists on this machine, six megabytes, and a query that is not
     * asking pays a `split_whitespace` and three string comparisons.
     *
     * Behind five seconds of cache because the words after "recent" narrow the
     * list, so typing "recent tax" would otherwise re-read the folder per
     * letter. Bounded to three hundred documents, which is what stops the
     * cache being a leak with a good reason.
     *
     * The existence check is the second closure and is deliberately separate:
     * a path out of a jump list is often gone, and asking the filesystem about
     * three hundred of them per keystroke would cost more than reading them
     * did. Only the handful that survived the filter are asked about, and the
     * same call says whether it is a folder, which decides the row's mode.
     */
    let opened = crate::jumplists::matched(
        &query,
        || crate::jumplists::now(&core.fresh_jumplists),
        |path| std::fs::metadata(path).ok().map(|found| found.is_dir()),
    );

    splice_suggestions(
        &mut results,
        opened
            .iter()
            .map(registry::jumplist_record)
            .collect::<Vec<_>>(),
    );

    /*
     * The notes somebody has written, when the query asks for one.
     *
     * The same gate the media, terminal and jump list rows have, with a switch
     * in front of it: `notes::matched` answers on a `bool` before it reaches
     * the word, so a machine with notes turned off never constructs the
     * service, never opens the file and never sorts a list.
     *
     * The gate is deliberately narrower than the others. A note's text is
     * searched, and searching it from every query would put a paragraph out of
     * somebody's diary underneath an application, so the word has to be asked
     * for by name before any of it is looked at.
     *
     * `New Note` last, not first. Somebody typing `note` twice a day is
     * usually going back to the one they wrote this morning, and a row that
     * makes something new sitting under the cursor is the wrong default for a
     * key pressed without looking.
     */
    let notes = crate::notes::matched(&query, notes_on, || core.notes.all(core));

    if let Some(asked) = notes {
        let mut rows: Vec<registry::RankedCommand> =
            asked.found.iter().map(registry::note_record).collect();
        rows.push(registry::new_note_record());

        splice_suggestions(&mut results, rows);
    }

    /*
     * Sums answered earlier, when the query asks for them by name.
     *
     * `sums::matched` holds its own gate on the first word and takes the
     * reading as a closure, so a query that is not the word never opens the
     * file. The rows are the answer rows they were, so Enter copies again and
     * the same action moves the sum back to the top.
     */
    /*
     * The time somewhere, when the query names a city.
     *
     * `zones::matched` holds its own gate on the first or last word and takes
     * the table as a closure, so a keystroke that is not a question about
     * time never enumerates a zone. The table is Windows' own, read at most
     * once an hour.
     */
    let clocks = crate::zones::matched(&query, || {
        core.fresh_zones
            .get(|| std::sync::Arc::new(crate::zones::all()))
    });

    if !clocks.is_empty() {
        let rows = clocks.iter().map(registry::clock_record).collect();
        splice_suggestions(&mut results, rows);
    }

    /*
     * Installed fonts, when the query asks for them by name.
     *
     * `fonts::matched` holds its own gate on the first word and takes the
     * reading as a closure, held ten minutes once taken, so no keystroke
     * that is not the word enumerates a font.
     */
    let faces = crate::fonts::matched(&query, || {
        core.fresh_fonts
            .get(|| std::sync::Arc::new(crate::fonts::installed()))
    });

    if !faces.is_empty() {
        let rows = faces
            .iter()
            .map(|name| registry::font_record(name))
            .collect();
        splice_suggestions(&mut results, rows);
    }

    /*
     * The modes a display can be set to, when the query asks.
     *
     * Enumerated on the ask, which is one word, and not cached: a display
     * list is short and a mode list is a millisecond, and both are wrong the
     * moment a monitor is plugged in.
     */
    if let Some(asked) = crate::displays::asked(&query) {
        let devices = crate::displays::devices();
        let chosen = match asked.display {
            Some(number) => devices.iter().find(|(index, _)| *index == number),
            None => devices.first(),
        };

        if let Some((index, device)) = chosen {
            let modes = crate::displays::matched(&asked, crate::displays::modes(device, *index));
            let rows = modes.iter().map(registry::display_mode_record).collect();
            splice_suggestions(&mut results, rows);
        }
    }

    let past = crate::sums::matched(&query, || {
        core.sums
            .recall(&crate::sums::path(&crate::state::data_dir(core)))
    });

    if !past.is_empty() {
        let rows = past
            .iter()
            .enumerate()
            .map(|(at, one)| registry::past_answer_record(at, one))
            .collect();

        splice_suggestions(&mut results, rows);
    }

    /*
     * The timer somebody has just described, before it is set.
     *
     * `timers::matched` holds its own gate on the first word, so a query that
     * is not asking pays a `split_whitespace` and three comparisons. Nothing
     * is written down here and no clock is set: the row says what will happen
     * and Enter is what makes it happen.
     *
     * The clock is read only once a timer has actually been recognised, which
     * is what keeps the row's "at 14:35" honest without asking the machine the
     * time on every keystroke.
     */
    #[cfg(windows)]
    if let Some(timer) = crate::timers::matched(&query) {
        let at = crate::timers::fires_at(crate::timers::now(), timer.after);

        splice_suggestions(
            &mut results,
            vec![registry::reminder_record(&query, &timer, at)],
        );
    }

    /*
     * Above everything, because when a query IS a sum, or a request for a
     * UUID, the answer is the only thing wanted.
     *
     * Both return nothing for the ninety-nine queries in a hundred that are
     * searches, so this costs those nothing. The calculator is asked first
     * because its gate is the stricter of the two: it has to guess whether a
     * string is arithmetic at all, while a utility is asked for by name.
     */
    // Dates go first: `today + 3 weeks` and `2026-03-01 - 2026-01-15` are
    // both things the calculator would otherwise hand to fend as arithmetic
    // on integers, and its gate is the one place a date sum cannot be told
    // from a sum.
    // A colour written one way is offered in the others, above everything,
    // the way a sum's answer is. The gate is the first character, so a
    // search that is not a colour pays one comparison.
    // The rows put above everything: a colour's other forms, then the answer above them.
    let mut ahead = 0;
    if let Some(colour) = crate::colour::parse(&query) {
        let hex = colour.hex();
        let rows: Vec<registry::RankedCommand> = colour
            .other_forms(&query)
            .into_iter()
            .map(|(which, text)| registry::colour_record(which, &text, &query, &hex))
            .collect();

        ahead += rows.len();
        results.splice(0..0, rows);
    }

    let answer = crate::dates::evaluate(&query, crate::dates::today())
        .or_else(|| calculator::evaluate(&query))
        .or_else(|| crate::utilities::evaluate(&query));

    if let Some(answer) = answer {
        ahead += 1;
        results.insert(0, registry::answer_record(&answer.text, &answer.input));
    }

    /*
     * Extensions that are behind, at the very top of the root list.
     *
     * **Put there rather than spliced, and only with nothing typed.**
     * `splice_suggestions` places a row above the first weak match, which is
     * right for every other row that arrives this way because all of them
     * answer a word somebody typed. This one answers nothing anybody typed.
     * With an empty query `search_excluding` classes every row `ExactTitle`,
     * so there is no weak match to sit above and a spliced row lands at the
     * bottom of the list, which is the opposite of the one thing it is for.
     *
     * With something typed it does not appear at all. A row that led a real
     * query would take Enter from what somebody was reaching for, which is the
     * same argument the ranker makes about why a pin only leads on an empty
     * query. "Update Extensions" is already a builtin and already answers the
     * word, so nothing is lost.
     *
     * Costs a lock and a `Vec::is_empty` on every other keystroke. The service
     * is read rather than asked: nothing here checks anything, and a check that
     * has never run leaves this empty.
     */
    // Empty on every other keystroke, which is all this costs there.
    let mut recent: Vec<String> = Vec::new();

    if query.trim().is_empty() {
        /*
         * The last few things opened, under the pins and above the rest.
         *
         * Hoisted out of the list rather than looked up and inserted. An
         * empty query already ranks every row by frecency, so anything
         * opened recently is near the front of `results` already, and what
         * gets moved is the row itself: there is no second construction to
         * keep in step and no way for the copy at the top to disagree with
         * the real one.
         *
         * Under the pins, because a pin is a decision somebody made and
         * this is a side effect of what they happened to do.
         */
        let lead = results
            .iter()
            .take_while(|ranked| pinned.contains(&ranked.command.id))
            .count();

        recent = ranking
            .frecency
            .recent(RECENT_ROWS)
            .into_iter()
            .map(str::to_string)
            .collect();

        // Moved rather than copied, so a row is never in the list twice.
        for (nth, id) in recent.iter().enumerate() {
            let Some(at) = results.iter().position(|r| r.command.id == *id) else {
                continue;
            };

            if at > lead + nth {
                let row = results.remove(at);
                results.insert(lead + nth, row);
            }
        }

        let standing = core.extension_updates.read(&crate::state::data_dir(core));

        if !standing.behind.is_empty() {
            let titles: Vec<String> = standing.behind.iter().map(|it| it.title.clone()).collect();

            results.insert(
                0,
                registry::extensions_behind_record(standing.behind.len(), &titles),
            );
        }
    }

    // One Results list for a typed query (SECTION-CS 2.5, SECTION-CS-SORT 2.9): the index's rows
    // above the line are "Results"; below a spliced suggestion the rest are "More Results", and
    // with nothing above the line the suggestion leads and the rows after it are "Results".
    let filed = Filed {
        typed,
        ahead,
        above: above_the_line,
        below: below_the_line,
        total: results.len(),
    };
    let heading_at = |at: usize| filed.heading(at);

    // Narrowed to what the window actually reads on the way out. The ranked
    // form carries the fields matching needs, which is most of the bytes and
    // none of the use once ranking is over.
    Ok(results
        .into_iter()
        .enumerate()
        .map(|(at, ranked)| {
            // Looked up here rather than carried through ranking: only the
            // rows that survive are drawn, and only drawn rows show a name.
            let alias = index
                .aliases
                .for_command(&ranked.command.id)
                .map(str::to_string);
            let mut result: registry::SearchResult = ranked.into();
            result.alias = alias;

            // Filed by when it was opened rather than by what it is. Empty
            // unless nothing was typed, so this is a scan of five strings
            // against nothing on every other keystroke.
            if recent.iter().any(|id| *id == result.id) {
                result.heading = Some("Recents".to_string());
            }
            if let Some(heading) = heading_at(at) {
                result.heading = Some(heading.to_string());
            }

            result
        })
        .collect())
}

/// How a typed root query's list is laid out once every suggestion is in it: `ahead` rows put
/// above everything (a colour's forms, the answer), then the index's `above` rows above the line,
/// the spliced suggestions, and the index's `below` rows last, `total` in all.
#[derive(Clone, Copy, Debug)]
struct Filed {
    typed: bool,
    ahead: usize,
    above: usize,
    below: usize,
    total: usize,
}

impl Filed {
    /// The heading the row at `at` files under (SECTION-CS 2.5, SECTION-CS-SORT 2.9): the index's
    /// rows above the line are "Results"; below a spliced suggestion the rest are "More
    /// Results", and with nothing above the line the suggestion leads and the rows after it are
    /// "Results". `None` for every other row (its own kind's heading), and for an empty query.
    fn heading(&self, at: usize) -> Option<&'static str> {
        let spliced = self.total - self.ahead - self.above - self.below;
        if !self.typed || at < self.ahead {
            None
        } else if at < self.ahead + self.above {
            Some(RESULTS)
        } else if at >= self.total - self.below {
            Some(if spliced > 0 && self.above > 0 {
                MORE_RESULTS
            } else {
                RESULTS
            })
        } else {
            None
        }
    }
}

/// Where a set of switches are set, right now.
///
/// The row that was pressed is not the only one that can have changed. The
/// audio outputs are one switch each but one choice between them, so turning
/// on Speakers turns off everything else, and nothing about the Speakers row
/// says so. Asked for the switches on screen, which is a handful, and answered
/// out of the same reading the search took, so it is arithmetic rather than a
/// second trip to the sound system.
///
/// Ids that are not switches answer `null`, which is the same answer they give
/// everywhere else: this is not a thing that is on or off.
pub async fn system_states(
    core: &'static crate::core::Core,
    ids: Vec<String>,
) -> Result<Vec<Option<bool>>, String> {
    let index = core.registry.index();
    let live = crate::system::live(&core.fresh_live);

    let states = crate::system::states_for(
        index
            .commands
            .iter()
            .map(|row| (row.id.as_str(), row.entrypoint.as_str())),
        &ids,
        &live,
    );

    /*
     * Private mode answers here too, because this is the one question the
     * window asks after pressing a row that has a state.
     *
     * It is not a Windows switch and is not in `system::states_for`, so
     * without this it answered `null` and the window left the row showing what
     * it said before it was pressed. A switch that reads the same after being
     * pressed is a switch that looks broken.
     */
    let private = registry::builtin_id(registry::PRIVATE_MODE);
    let paused = core.privacy.paused();

    Ok(states
        .into_iter()
        .zip(ids.iter())
        .map(|(state, id)| {
            if *id == private {
                Some(paused)
            } else if registry::is_open_binding(id) {
                Some(open_binding_on(core, id))
            } else {
                state
            }
        })
        .collect())
}

/// Whether the open binding whose switch row is `id` opens Flashrail now.
fn open_binding_on(core: &'static crate::core::Core, id: &str) -> bool {
    if id == registry::builtin_id(registry::WINDOWS_KEY) {
        core.expander.windows_key()
    } else {
        core.expander.opens_with(crate::preferences::ALT_SPACE)
    }
}

/// A picture of one open window, for the switcher.
///
/// Asked for the selected row only, never for the list: opening the switcher
/// on twenty windows must not photograph twenty windows. `None` when the
/// window has closed, is minimized, or refuses to be photographed, which is
/// not an error worth a message: a switcher with no picture is a switcher.
pub async fn window_preview(
    core: &'static crate::core::Core,
    id: String,
) -> Result<Option<String>, String> {
    let Ok(handle) = id.parse::<isize>() else {
        return Ok(None);
    };

    /*
     * On a blocking task, because this photographs a window and encodes a
     * picture: tens of milliseconds of GDI and PNG, which has no business on
     * an async worker.
     *
     * The state is fetched inside rather than borrowed from a `State`
     * parameter, because a borrow cannot cross onto another thread and a
     * handle can.
     */
    /*
     * Private mode means no picture rather than an error.
     *
     * A switcher with no preview is a switcher, which is what the comment
     * above says about a window that refuses to be photographed, and the row
     * that switched private mode on is what explains why. An error here would
     * put a message about Flashrail on screen once per arrow key.
     */
    let Ok(allowed) = crate::privacy::allow(&core.privacy) else {
        return Ok(None);
    };

    tokio::task::spawn_blocking(move || core.previews.of(&allowed, handle))
        .await
        .map_err(|err| format!("could not photograph that window: {err}"))
}

/// Drops every window picture.
///
/// Called when the switcher closes. A preview is a picture of a moment, and
/// keeping them would mean showing a window as it was rather than as it is.
pub fn forget_previews(core: &'static crate::core::Core) {
    core.previews.forget();
}

/// A look inside the one file under the cursor.
///
/// Asked for the selected row only and only once the selection has settled,
/// never for the list: arrowing through twenty results must not open twenty of
/// somebody's files. `None` when there is nothing worth showing, which is most
/// files and is not an error.
///
/// `asked_at` is the previews' [`generation`](crate::previews::Previews::generation) where
/// the look was asked for, on the thread that also forgets: a forget after it keeps nothing.
///
/// Off the workers, because this opens somebody's file: eight kilobytes for anything that is
/// not a picture, and up to two megabytes and a base64 for one that is. The read is the core's
/// file table's, [`Core::file_reads`](crate::core::Core::file_reads): one per file at a time and
/// two to a volume, because the file can be on a share that does not answer. A return to that
/// file waits on the read already in flight, and the answer is used whenever it comes. The wait
/// ends when this future is dropped, and the answer is shared by everybody waiting for it.
pub async fn file_preview(
    core: &'static crate::core::Core,
    path: String,
    asked_at: u64,
) -> Result<std::sync::Arc<Option<crate::previews::Look>>, String> {
    if let Some(kept) = core.previews.kept(&path) {
        return Ok(std::sync::Arc::new(kept));
    }
    // Keyed as given, as Tab's folders are.
    let Some(found) = core.file_reads.of(&path, path.clone()).await else {
        return Ok(std::sync::Arc::new(None));
    };
    core.previews.keep(&path, asked_at, &found);
    Ok(found)
}

/// Drops every look inside a file.
///
/// Called when the list showing them goes away and when the window hides. Up to
/// twelve of these hold up to two megabytes each of somebody's picture, and a
/// hidden launcher holding those is exactly the shape of leak `P2-06` closed.
pub fn forget_file_previews(core: &'static crate::core::Core) {
    core.previews.forget_files();
}

/// The window has painted, which is when a summon is actually over.
///
/// Rust can see when the window was told to show itself and not when the page
/// finished drawing, and the page is the half somebody is waiting for: a
/// window that is up and blank is not a launcher you can type into. So the
/// window reports this, once, from inside the frame that follows the summon.
///
/// Deliberately does nothing if no summon is in flight. A page that reloads,
/// or a window shown some other way, would otherwise be recorded as a summon
/// that took as long as the launcher had been sitting open.
pub fn summon_painted(core: &'static crate::core::Core) {
    core.timings.summon_painted();
}

/// One batch of readings the page took, handed over when it was put away.
///
/// The other measurements the window owns: how long a keystroke took to reach
/// a screen, and how long an extension took to draw its first view. Rust knows
/// when it answered and not when the answer was drawn, and the drawing is the
/// half somebody waited for.
///
/// **A batch rather than a call per keystroke, deliberately.** The budget
/// table allows one keystroke one search and one delayed page, so reporting on
/// those two with a third call would be the instrumentation breaking a budget
/// in order to measure one.
///
/// An unrecognised name is refused rather than filed somewhere. A page and a
/// binary that disagree about what they are measuring should say so, and the
/// alternative is a keystroke's time appearing in an extension's row.
pub fn painted(
    core: &'static crate::core::Core,
    what: String,
    took_us: Vec<u64>,
) -> Result<(), String> {
    let Some(what) = crate::timing::Painted::parse(&what) else {
        return Err(format!("nothing called {what:?} is measured here"));
    };

    let took: Vec<std::time::Duration> = took_us
        .into_iter()
        .map(std::time::Duration::from_micros)
        .collect();

    core.timings.painted_all(what, &took);
    Ok(())
}

/// What reaching the launcher has cost lately.
///
/// Read by the settings window and by the probe that holds the budget. The
/// numbers are the ones the audit refused to let anybody claim without
/// measuring.
pub fn timings(core: &'static crate::core::Core) -> crate::timing::Report {
    core.timings.report()
}

/// The programs playing sound, matching a query.
///
/// Its own command for the reason the window switcher has one: a different
/// corpus with a different lifetime. The index is scanned once and cached; a
/// program has a volume of its own only while it is playing something, so this
/// is enumerated when it is asked for.
///
/// Not part of the root list, and that is a measurement rather than a taste.
/// Enumerating costs about three milliseconds, and the root list runs on every
/// keystroke whether or not anything about sound was typed. It sits behind its
/// own row instead, so it costs nothing until somebody wants it.
pub async fn search_app_volume(
    core: &'static crate::core::Core,
    query: String,
) -> Result<Vec<registry::SearchResult>, String> {
    let _timing = core.timings.timing("app volume");

    // Blocking: a COM apartment and an enumeration of the audio engine. The
    // core goes in rather than a borrow, because the reading happens on a
    // thread that outlives this call.
    let sessions = core
        .threads
        .lanes
        .audio
        .run(move || crate::app_volume::sessions(&core.fresh_volume))
        .await
        .unwrap_or_default();

    let records: Vec<registry::CommandRecord> = sessions
        .into_iter()
        .map(|session| registry::audio_session_record(&session))
        .collect();

    // An empty query is the whole list, in the order the audio engine gave
    // them, which puts what started playing most recently first.
    if query.trim().is_empty() {
        // Cloned per row rather than by taking the vector, because the corpus
        // is shared and the picker is one of several readers of it.
        return Ok(records
            .iter()
            .cloned()
            .map(registry::SearchResult::from_record)
            .collect());
    }

    let ranking = core.registry.ranking();

    let results = registry::search_excluding(
        records.iter(),
        &query,
        &ranking.frecency,
        // A session is not in the index, so nothing can have been given a name
        // for one: an alias points at a command id that survives a restart.
        &registry::Aliases::default(),
        now_seconds(),
        registry::SEARCH_LIMIT,
        // A program that is playing is a fact rather than a preference.
        // Hiding it would mean not being able to turn down the thing making
        // the noise.
        registry::Excluded::none(),
        // Not the root list, so nothing is pinned to the top of it.
        &[],
    );

    Ok(results.into_iter().map(Into::into).collect())
}

/// What is running, matching a query.
///
/// Its own command for the reason the volume list has one: a different corpus
/// with a different lifetime. The index is scanned once and cached; a process
/// exists only while it is running, and the list is wrong the moment anything
/// starts or stops.
///
/// **Not part of the root list, and that is the whole reason it is here.**
/// Walking every process on the machine, opening each one and reading its
/// working set, is not something to do because somebody typed the letter p.
/// It sits behind a row of its own, so it costs nothing until somebody asks.
///
/// Anything Windows needs is dropped, because a row drawn only to refuse is a
/// worse row than no row. Flashrail's own processes stay: what the launcher costs
/// is a fair question to ask a list of what things cost, and quitting one is
/// refused when it is tried rather than hidden from view.
///
/// The refusing is the action's, not this list's. Nothing here is a gate: a
/// hotkey, a workflow and the model all reach the same action without passing
/// through a search, so the check that matters is the one at the other end.
pub async fn search_processes(
    core: &'static crate::core::Core,
    query: String,
) -> Result<Vec<registry::SearchResult>, String> {
    let _timing = core.timings.timing("processes");

    // Blocking: an enumeration of every process on the machine. The core goes
    // in rather than a borrow, because the reading happens on a thread that
    // outlives this call.
    let running = core
        .threads
        .lanes
        .processes
        .run(move || crate::processes::listed(&core.fresh_processes))
        .await
        .unwrap_or_default();

    let records: Vec<registry::CommandRecord> = running
        .into_iter()
        .filter(|process| !crate::processes::is_protected(&process.name))
        .map(|process| registry::process_record(&process))
        .collect();

    // An empty query is the whole list, in the order `running` produced, which
    // is heaviest first: what somebody opening this came to find.
    if query.trim().is_empty() {
        return Ok(records
            .into_iter()
            .map(registry::SearchResult::from_record)
            .collect());
    }

    let ranking = core.registry.ranking();

    let results = registry::search_excluding(
        records.iter(),
        &query,
        &ranking.frecency,
        // A process is not in the index, so nothing can have been given a name
        // for one: an alias points at a command id that survives a restart.
        &registry::Aliases::default(),
        now_seconds(),
        registry::SEARCH_LIMIT,
        // What is running is a fact rather than a preference. Hiding a row
        // here would mean not being able to quit the thing eating the machine.
        registry::Excluded::none(),
        // Not the root list, so nothing is pinned to the top of it.
        &[],
    );

    Ok(results.into_iter().map(Into::into).collect())
}

/// The pressable controls of the window somebody was in, matching a query.
///
/// **Not part of the root list, for the same reason the process list is not,
/// only more so.** Reading a window's controls walks another program's tree
/// across the process boundary; done on every keystroke against whatever
/// happened to be in front, the launcher would be interrogating the window
/// behind it while somebody searches for a calculator. Against a
/// Firefox-family browser the first such read switches that browser's
/// accessibility engine on for the life of the process, which is a cost
/// nobody asked for. So it sits behind a row of its own and costs exactly
/// nothing until somebody opens it.
///
/// **Which window is not a parameter**, and that is deliberate. The window is
/// whichever one the launcher took the foreground from, which Flashrail already
/// records to hand focus back on dismissal. Passing a handle in from the
/// frontend would make the window somebody's controls are read from a value
/// the window layer could get wrong, and there is no honest way for a
/// launcher's own field to name a window it is not in front of.
///
/// The refusing is `controls::read`'s, not this list's: a hotkey and the
/// action registry reach the same code without passing through a search.
pub async fn search_controls(
    core: &'static crate::core::Core,
    query: String,
) -> Result<Vec<registry::SearchResult>, String> {
    let _timing = core.timings.timing("controls");

    let Some(window) = core.platform.window_before_summon() else {
        return Err("nothing was in front when Flashrail opened".to_string());
    };

    // Cross-process COM calls that block, so never on an async worker: the read runs on a
    // thread a quit does not wait for, one per window however many keystrokes ask, the same
    // rule the tab read follows and for the same reason. A keystroke waits for it as long as a
    // press would, at most; the walk itself stops at its own deadline.
    let platform = core.platform.clone();
    let key = window.to_string();
    let reading = core
        .control_reads
        .of(&key, Box::new(move || platform.window_controls(window)));
    let read = match tokio::time::timeout(crate::controls::PRESS_WAIT, reading).await {
        Ok(Some(read)) => (*read).clone()?,
        // The quit was raised, or the read panicked.
        Ok(None) => return Err("reading that window failed".to_string()),
        Err(_) => return Err(crate::controls::NOT_ANSWERING.to_string()),
    };

    let records: Vec<registry::CommandRecord> = read
        .controls
        .iter()
        .map(|control| {
            registry::control_record(
                control,
                &read.app,
                (!read.app_path.is_empty()).then_some(read.app_path.as_str()),
            )
        })
        .collect();

    // An empty query is every control, in the order the window has them, which
    // is roughly the order somebody looking at it would read them in. Ranking
    // an empty query would replace that with an alphabet.
    if query.trim().is_empty() {
        return Ok(records
            .into_iter()
            .map(registry::SearchResult::from_record)
            .collect());
    }

    let ranking = core.registry.ranking();

    let results = registry::search_excluding(
        records.iter(),
        &query,
        &ranking.frecency,
        // A control is not in the index, so nothing can have been given a name
        // for one: an alias points at a command id that survives a restart,
        // and this one does not survive the window being redrawn.
        &registry::Aliases::default(),
        now_seconds(),
        registry::SEARCH_LIMIT,
        // What a window offers is a fact rather than a preference. Hiding a
        // row here would mean not being able to press the one button somebody
        // opened this to reach.
        registry::Excluded::none(),
        // Not the root list, so nothing is pinned to the top of it.
        &[],
    );

    Ok(results.into_iter().map(Into::into).collect())
}

/// The open windows matching a query.
///
/// Separate from `search_commands` for the reason file search is separate: it
/// is a different corpus with a different lifetime. The index is scanned once
/// and cached; the desktop is enumerated fresh every time, because a window
/// list is wrong the moment anything is opened or closed.
///
/// Ranked by the same function as everything else. A window is a
/// `CommandRecord` for exactly as long as the ranking takes, so "chrome"
/// finds Chrome windows by the same rules that make it find Chrome.
pub async fn search_windows(
    core: &'static crate::core::Core,
    query: String,
) -> Result<Vec<registry::SearchResult>, String> {
    let _timing = core.timings.timing("windows");

    // Blocking: enumeration is synchronous Win32 and touches every top-level
    // window on the desktop.
    let records = core
        .threads
        .lanes
        .windows
        .run(windowing::records)
        .await
        .unwrap_or_default();

    // An empty query is the switcher, and its order is already right.
    //
    // Enumeration walks the Z-order from the front, which is what recency
    // means for windows. Ranking an empty query sorts by frecency and then by
    // title, which would replace "the window you were just in" with "the
    // window with the shortest name". Alt-Tab's whole value is that first
    // entry, so it is left alone.

    if query.trim().is_empty() {
        return Ok(records
            .into_iter()
            .take(registry::SEARCH_LIMIT)
            .map(registry::SearchResult::from_record)
            .collect());
    }

    let ranking = core.registry.ranking();

    // No exclusion terms. Those hide things from the index, and a window that
    // is open is a fact rather than a preference: hiding it would mean the
    // switcher cannot reach something the taskbar shows.
    let results = registry::search_excluding(
        records.iter(),
        &query,
        &ranking.frecency,
        // A window is not in the index, so nothing can have been given a name
        // for one. An alias points at a command id that survives a restart.
        &registry::Aliases::default(),
        now_seconds(),
        registry::SEARCH_LIMIT,
        registry::Excluded::none(),
        // Not the root list, so nothing is pinned to the top of it.
        &[],
    );

    Ok(results.into_iter().map(Into::into).collect())
}

/// Emoji matching a query.
///
/// Its own corpus rather than part of the index. Three thousand seven hundred
/// entries would nearly quadruple a fifteen-hundred-entry index that is ranked
/// on every keystroke, so that typing "smile" could find an emoji as well as
/// an application. Behind its own command, they cost nothing until asked for.
pub async fn search_emoji(
    core: &'static crate::core::Core,
    query: String,
    // Whether these are being offered beside results that were asked for.
    //
    // Emoji volunteer themselves into the root list, so they have to earn the
    // room: a handful, and only where the user plainly named the thing. Loose
    // matching would put a smiley in the middle of every search, because there
    // are nearly two thousand of them and their names are ordinary words.
    //
    // The picker itself passes nothing, because there the emoji ARE the list.
    inline: Option<bool>,
) -> Result<Vec<registry::SearchResult>, String> {
    let _timing = core.timings.timing("emoji");

    let tone = core.prefs.inner.lock().await.emoji.tone;

    // The same corpus the inline search uses, so the picker does not build a
    // second copy of two thousand records every time it is opened.
    let records = core.emoji.records(tone);

    let index = core.registry.index();
    let ranking = core.registry.ranking();

    // An empty query lists them in their own order, which is by group and then
    // by how Unicode arranged them: smileys, people, animals, food. Ranking
    // that by frecency would scatter related emoji across the list.
    if query.trim().is_empty() {
        // Cloned per row rather than by taking the vector, because the corpus
        // is shared now and the picker is one of several readers of it.
        return Ok(records
            .iter()
            .cloned()
            .map(registry::SearchResult::from_record)
            .collect());
    }

    let results = registry::search_excluding(
        records.iter(),
        &query,
        &ranking.frecency,
        &index.aliases,
        now_seconds(),
        registry::SEARCH_LIMIT,
        registry::Excluded::none(),
        // Not the root list, so nothing is pinned to the top of it.
        &[],
    );

    if !inline.unwrap_or(false) {
        return Ok(results.into_iter().map(Into::into).collect());
    }

    Ok(results
        .into_iter()
        .filter(|ranked| {
            registry::match_class_with_alias(
                &query,
                &ranked.command,
                index.aliases.for_command(&ranked.command.id).unwrap_or(""),
            )
            .is_some_and(registry::is_strong)
        })
        .take(INLINE_EMOJI)
        .map(Into::into)
        .collect())
}

/// Puts a second search's results into the first, by how well each matched.
///
/// Above everything the index only half-recognised, below everything it knew
/// by name. Neither list is reordered within itself and nothing is dropped.
///
/// Appending was wrong and measuring showed how wrong: **typing `tada` matched
/// eighty-four things in the index, every one a coincidence of spelling, and
/// the emoji somebody had plainly named landed eighty-fifth**, where Enter
/// opened a Flashrail setting instead.
///
/// This rule used to live in the window, in TypeScript, which meant a second
/// invoke per keystroke to have something to splice. It is here now, and this
/// is where its tests are.
fn splice_suggestions(
    results: &mut Vec<registry::RankedCommand>,
    suggestions: Vec<registry::RankedCommand>,
) {
    if suggestions.is_empty() {
        return;
    }

    let at = results
        .iter()
        .position(|hit| !registry::is_strong(hit.class))
        .unwrap_or(results.len());

    results.splice(at..at, suggestions);
}

/// The few emoji worth offering beside an ordinary search.
///
/// Empty for an empty query, and empty unless the query plainly names one:
/// `is_strong` is the same test the ranker uses to separate "this is what you
/// asked for" from "these letters are in there somewhere". Without it every
/// search would carry a smiley, because there are nearly two thousand of them
/// and their names are ordinary words.
fn inline_emoji(
    query: &str,
    index: &crate::state::Index,
    ranking: &crate::state::Ranking,
    emoji: &crate::emoji::Emoji,
    tone: crate::emoji::Tone,
) -> Vec<registry::RankedCommand> {
    if query.trim().is_empty() {
        return Vec::new();
    }

    // Shared and built once per tone. This runs on every keystroke, and
    // building two thousand records each time was a megabyte of allocation
    // thrown away a moment later.
    let records = emoji.records(tone);

    registry::search_excluding(
        records.iter(),
        query,
        &ranking.frecency,
        &index.aliases,
        now_seconds(),
        registry::SEARCH_LIMIT,
        registry::Excluded::none(),
        // Not the root list, so nothing is pinned to the top of it.
        &[],
    )
    .into_iter()
    .filter(|ranked| {
        registry::match_class_with_alias(
            query,
            &ranked.command,
            index.aliases.for_command(&ranked.command.id).unwrap_or(""),
        )
        .is_some_and(registry::is_strong)
    })
    .take(INLINE_EMOJI)
    .collect()
}

/// How many emoji may appear beside an ordinary search.
///
/// Few. They are volunteering rather than being asked for, and a row of them
/// pushing applications off the screen is worse than not offering any.
const INLINE_EMOJI: usize = 4;

/// Every display, for laying windows out.
pub async fn list_monitors() -> Result<Vec<windowing::Monitor>, String> {
    Ok(windowing::monitors())
}

/// The program that opens a web address on this machine.
///
/// So the row offering to search the web can wear the mark of the browser it
/// will open, rather than Flashrail's. The row is not Flashrail doing something; it is
/// Flashrail handing the question to that program, and it should look like it.
pub async fn default_browser() -> Result<Option<String>, String> {
    Ok(browsers::default_browser().map(|path| path.to_string_lossy().into_owned()))
}

/// The search engines Flashrail knows.
///
/// Named by Rust so the list exists once. A settings pane holding its own copy
/// is a second place to add an engine and a first place to forget one.
pub async fn search_engines() -> Result<Vec<crate::websearch::Engine>, String> {
    Ok(crate::websearch::ENGINES.to_vec())
}

/// Which browsers are on this machine, named.
///
/// So the settings page can say what would be read rather than leaving somebody
/// to trust a switch. A feature that reads a browsing history should be able to
/// answer "whose?" before it is turned on.
///
/// Names only, and each one once: a browser with four profiles is still one
/// browser as far as the question goes.
pub async fn browser_profiles() -> Result<Vec<KnownBrowser>, String> {
    let mut found: Vec<KnownBrowser> = Vec::new();

    for profile in browsers::profiles() {
        if found.iter().any(|known| known.name == profile.browser) {
            continue;
        }

        found.push(KnownBrowser {
            name: profile.browser,
            program: profile.program.map(|p| p.to_string_lossy().into_owned()),
        });
    }

    Ok(found)
}

/// A browser Flashrail found, and the program behind it.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownBrowser {
    pub name: String,
    /// So the pane can show the browser's own mark rather than describing it.
    pub program: Option<String>,
}

/// Pages a browser remembers, visited or saved.
///
/// Separate from `search_commands` for the same reason files are: it reads
/// files that belong to other programs and are large, so the window asks for it
/// behind a debounce and lets what Flashrail already knows appear first.
///
/// Copies live under Flashrail's own data directory rather than in the system
/// temporary folder. They are derived from somebody's browsing history, and
/// leaving that in a world-writable directory that nothing ever cleans is not
/// where it belongs.
///
/// **Every copy is read only after the summon's update of it has ended** (D255): made fresh,
/// given up (read as it was), or not behind at all. The answer is never corrected after it lands.
async fn matching_pages(
    query: String,
    settings: crate::preferences::Browsers,
    token: u64,
    reading: Reading,
) -> Result<Vec<browsers::Hit>, String> {
    let Reading {
        scratch,
        copies,
        searching,
        pages,
        updates,
        profiles,
    } = reading;

    if !settings.enabled {
        return Ok(Vec::new());
    }

    /*
     * Checked before anything is read, because the cheapest version of this
     * search is still expensive.
     *
     * A first copy of a history is tens of megabytes. Doing that for a
     * keystroke that has already been overtaken is the clearest waste in the
     * whole search path.
     */
    if !searching.is_current(token) {
        return Ok(Vec::new());
    }

    let limit = settings.max_results as usize;
    let want = browsers::Want {
        history: settings.history,
        bookmarks: settings.bookmarks,
    };
    let summon = copies.summon();
    // Wanted while this search is the latest, its summon is not over and the launcher is up in it
    // (CB4B m2, CB4C M3): a hide moves no search token, so the summon is what stops a search on a
    // launcher put away, and a search that begins after the hide takes the hide's own count.
    let wanted = move || copies.live(summon) && searching.is_current(token);
    let read = {
        let (query, scratch, profiles) = (query.clone(), scratch.clone(), profiles.clone());
        move || browsers::search_in(&profiles(), &query, limit, want, &scratch, copies)
    };

    // Reads files, so it never runs on an async worker; one at a time, and a search overtaken
    // while it waited for its turn reads nothing. **A search typed while its summon's update runs
    // waits for that update off the lane** (D250), so a tab's address check, which shares the
    // lane, never waits behind it there. An update the search before it on the lane began was
    // counted there, so this search sees it on its turn, gives the lane back and waits.
    let (behind, running) = loop {
        copies.settled(summon).await;
        let (listed, on_disk, read) = (profiles.clone(), scratch.clone(), read.clone());
        let turn = pages
            .run_if(wanted, move || {
                if copies.updating(summon) {
                    return None;
                }
                let behind = browsers::behind_in(&listed(), want, &on_disk, copies, summon);
                if behind.is_empty() {
                    return Some(Turn::Read(read()));
                }
                // Counted before the lane is given back, so the next search sees it.
                Some(Turn::Behind(behind, copies.running(summon)))
            })
            .await;
        match turn {
            None => return Ok(Vec::new()),
            Some(Err(err)) => return Err(format!("browser search failed: {err}")),
            Some(Ok(None)) => continue,
            Some(Ok(Some(Turn::Read(hits)))) => return Ok(hits),
            Some(Ok(Some(Turn::Behind(behind, running)))) => break (behind, running),
        }
    };

    // The summon's update (D247 b): each copy this search would read behind brought up to its
    // browser's files first, on the updates' own lane (D250), counted until it ends. It stops
    // once the summon is over (CB4 M5).
    let _ = updates
        .run_if(
            move || copies.live(summon),
            move || {
                let _running = running;
                browsers::freshen(&behind, &scratch, copies, summon)
            },
        )
        .await;

    // Then the copies read as they are now, **asked again first whether the search is still
    // wanted** (CB4B M3): a summon that ended during the update's last making reads nothing.
    match pages.run_if(wanted, read).await {
        None => Ok(Vec::new()),
        Some(Err(err)) => Err(format!("browser search failed: {err}")),
        Some(Ok(hits)) => Ok(hits),
    }
}

/// What a page search's turn on its lane came to: the copies read, or the copies it would read
/// that its summon has not made fresh, with their update counted.
enum Turn {
    Read(Vec<browsers::Hit>),
    Behind(Vec<std::path::PathBuf>, browsers::Running),
}

/// Where a page search reads, and the lanes it runs on (D250): the page searches' own, which a
/// tab's address check shares, and the history updates' own, so an update is never in front of
/// a tab's check.
#[derive(Clone)]
struct Reading {
    /// The history copies' folder.
    scratch: std::path::PathBuf,
    copies: &'static browsers::Copies,
    searching: &'static crate::state::Searching,
    pages: crate::threads::Lane,
    updates: crate::threads::Lane,
    /// The browser profiles to read, listed on the lane at each search.
    profiles: std::sync::Arc<dyn Fn() -> Vec<browsers::Profile> + Send + Sync>,
}

impl Reading {
    /// This PC's browsers, copied into the core's folder, on the core's lanes.
    fn of(core: &'static crate::core::Core) -> Reading {
        Reading {
            scratch: crate::state::data_dir(core).join("browser-copies"),
            copies: &core.history_copies,
            searching: &core.searching,
            pages: core.threads.lanes.browsers.clone(),
            updates: core.threads.lanes.history.clone(),
            profiles: std::sync::Arc::new(browsers::profiles),
        }
    }
}

/// The remembered pages of one search outside the index, which answer apart from its files and
/// tabs (D250), read from copies the summon's update has finished with (D255).
#[derive(Debug, Default)]
pub struct PagesFound {
    pub pages: Vec<browsers::Hit>,
}

/// The launcher's rows for remembered pages found for `query`, marked as [`Elsewhere::rows`]
/// marks them.
pub fn page_rows(hits: &[browsers::Hit], query: &str) -> Vec<crate::launcher::rows::Row> {
    crate::launcher::elsewhere::matched(
        hits.iter()
            .map(crate::launcher::elsewhere::page_row)
            .collect(),
        query,
    )
}

/// Everything the index does not hold, in one answer.
///
/// Files and browser pages, which are the two sources that read somebody
/// else's files rather than Flashrail's own index, and the two the window waits a
/// moment before asking for.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Elsewhere {
    pub files: Vec<files::FileHit>,
    pub pages: Vec<browsers::Hit>,
    /// Tabs the running browsers have open right now.
    pub tabs: Vec<TabRow>,
    /// A browser's tabs are still being read: they come as an answer of their own, from
    /// [`late_tabs`].
    pub tabs_late: bool,
}

/// One open tab, as a row.
///
/// A shape of its own rather than the domain type, for the one reason rule 9
/// allows: `entrypoint` is a **format**, and the window that draws the row is
/// the wrong place to know it. Written there, the composing and the parsing
/// would be one function in TypeScript and one in Rust, and the pair would
/// hold only for as long as nobody added a field. Here it is `Where`'s own
/// writer, and `Where`'s own reader takes it back.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TabRow {
    /// Stable while the tab lives, which is as long as the row is worth
    /// anything: the window it is in and the browser's own name for it.
    id: String,
    title: String,
    /// Which browser, for the row's group and its label.
    browser: String,
    /// That browser's program, for the row's icon.
    program: Option<String>,
    /// Already the tab in front of its own window.
    active: bool,
    /// Its address: the window's address field, for the tab in front only. Never taken from
    /// what the query found or from history, so the row says the same whatever was typed.
    address: Option<String>,
    /// Everything the action needs to find this tab again. See `uia::Where`.
    entrypoint: String,
}

/// The launcher's rows for files found for `query`, marked as [`Elsewhere::rows`] marks them.
pub fn file_rows(hits: &[files::FileHit], query: &str) -> Vec<crate::launcher::rows::Row> {
    crate::launcher::elsewhere::matched(
        hits.iter()
            .map(crate::launcher::elsewhere::file_row)
            .collect(),
        query,
    )
}

impl Elsewhere {
    /// The launcher's rows for what was found for `query`, in v0.4.8's order: files, then the
    /// tabs open now, then the pages a browser remembers; each title's letters that `query`
    /// matches marked as an index row's are.
    pub fn rows(&self, query: &str) -> Vec<crate::launcher::rows::Row> {
        crate::launcher::elsewhere::matched(self.found_rows(), query)
    }

    fn found_rows(&self) -> Vec<crate::launcher::rows::Row> {
        use crate::launcher::elsewhere::{file_row, page_row};
        let tabs = self.tabs.iter().map(|tab| {
            crate::launcher::elsewhere::tab_row(
                &tab.id,
                &tab.title,
                &tab.browser,
                tab.program.as_deref(),
                tab.address.as_deref(),
                &tab.entrypoint,
            )
        });
        self.files
            .iter()
            .map(file_row)
            .chain(tabs)
            .chain(self.pages.iter().map(page_row))
            .collect()
    }
}

impl TabRow {
    /// What the row carries, for the probe that presses Enter on one.
    ///
    /// The field stays private: everything else reads this through JSON, and
    /// a reader inside Rust would be a second way to get at a value whose only
    /// consumer is a command's answer.
    #[cfg(test)]
    pub(crate) fn entrypoint(&self) -> &str {
        &self.entrypoint
    }
}

impl From<crate::uia::Tab> for TabRow {
    fn from(tab: crate::uia::Tab) -> Self {
        let located = tab.located();

        Self {
            id: format!("browser-tab:{}:{}", tab.window, tab.key),
            title: tab.title,
            browser: tab.browser,
            program: tab.program,
            active: tab.active,
            address: tab.address,
            entrypoint: located.to_entrypoint(),
        }
    }
}

/// Tabs the running browsers have open, matching a query.
///
/// Here rather than beside `search_commands` for the same reason files and
/// history are here: it asks another program a question, so the window shows
/// what Flashrail already knows first and lets this arrive after.
///
/// **Nothing is read unless a browser is running.** The window list is
/// something the launcher enumerates anyway, so a machine with no browser open
/// spends one filter over a list it already has and never touches UI
/// Automation at all.
///
/// Answers whether a window's read is still out: only the keystroke that starts a read waits
/// for it, a moment at most, so nothing else this search finds waits on a browser.
async fn matching_tabs(
    core: &'static crate::core::Core,
    query: &str,
    settings: crate::preferences::Browsers,
    searching: &crate::state::Searching,
    token: u64,
) -> Result<(Vec<TabRow>, bool), String> {
    let open = tab_windows(&settings);
    if open.is_empty() {
        return Ok((Vec::new(), false));
    }

    // Checked here rather than earlier because the check above is the cheap
    // one and this is the expensive one: past this line the read crosses into
    // another program's process, once per window.
    if !searching.is_current(token) {
        return Ok((Vec::new(), false));
    }

    // Read once a summon, each window on a thread of its own (`uia::OpenTabs`); every later
    // keystroke ranks what was read.
    let asked = core.open_tabs.of(&open, &vouch(core, &settings)).await;
    Ok((ranked_tabs(asked.tabs, query, &settings), asked.late))
}

/// The browser windows whose tabs the settings ask for: none when tabs are off. Firefox's
/// separately, because reading one switches that browser's accessibility engine on and it
/// stays on (`preferences::Browsers`).
fn tab_windows(settings: &crate::preferences::Browsers) -> Vec<crate::uia::Open> {
    if !settings.tabs {
        return Vec::new();
    }
    let mut families = vec![crate::browsers::Family::Chromium];
    if settings.tabs_firefox {
        families.push(crate::browsers::Family::Firefox);
    }
    crate::uia::browser_windows(&crate::windowing::list(), &families)
}

fn ranked_tabs(
    tabs: Vec<crate::uia::Tab>,
    query: &str,
    settings: &crate::preferences::Browsers,
) -> Vec<TabRow> {
    crate::uia::rank(tabs, query, settings.max_results as usize)
        .into_iter()
        .map(TabRow::from)
        .collect()
}

/// The tabs for `query` once the reads [`search_elsewhere`] left out have landed: every tab
/// this summon then holds, ranked as its own were, for the window to put in place of the ones
/// it showed. Waits on no worker; nothing when no browser window is asked for.
pub async fn late_tabs(
    core: &'static crate::core::Core,
    query: String,
) -> Result<Elsewhere, String> {
    let settings = core.prefs.inner.lock().await.browsers.clone();
    let open = tab_windows(&settings);
    let tabs = if open.is_empty() {
        Vec::new()
    } else {
        ranked_tabs(
            core.open_tabs.landed(&open, &vouch(core, &settings)).await,
            &query,
            &settings,
        )
    };
    Ok(Elsewhere {
        files: Vec::new(),
        pages: Vec::new(),
        tabs,
        tabs_late: false,
    })
}

/// What decides whether a tab's address is shown: the browser's regular history, read from
/// the copy the page search keeps, one lookup at a time on the page search's own lane. A
/// summon's update of the copies runs on a lane of its own (D250), so a lookup never queues
/// behind it on a lane, but it can wait for that update's making of a copy through the copy's
/// lock (below): a copy being written is waited for, never read. With history reading off, no
/// address is shown.
///
/// **The true wait** (CB4B M4): on the lane, the one page search's reads ahead of it; through the
/// copies' locks, which reads share, only makings: at most one a profile of the tab's browser
/// (the summon's update making that copy, or another lookup's renewal), each wait given up past
/// `browsers::LOCK_WAIT` (2 s), plus its own renewal of a copy that missed. The whole lookup is
/// cut at `uia::VOUCH_WAIT` (2 s): past it the address is not shown, so two profiles each made
/// for a second or more can leave the tab in front without its address.
///
/// Called on a tab read's own thread, which waits on the lane through the runtime's handle.
fn vouch(
    core: &'static crate::core::Core,
    settings: &crate::preferences::Browsers,
) -> crate::uia::Vouch {
    if !settings.history {
        return std::sync::Arc::new(|_: &str, _: &[String]| false);
    }
    let scratch = crate::state::data_dir(core).join("browser-copies");
    let handle = tokio::runtime::Handle::current();
    // A copy this summon has not made fresh may lack the page in front: a miss asks a fresh one,
    // at most once a minute a profile.
    std::sync::Arc::new(move |browser: &str, forms: &[String]| {
        let (browser, forms, scratch) = (browser.to_string(), forms.to_vec(), scratch.clone());
        vouched_within(
            &handle,
            crate::uia::VOUCH_WAIT,
            core.threads
                .lanes
                .browsers
                .run(move || browsers::visited(&browser, &forms, &scratch, &core.history_copies)),
        )
    })
}

/// What `lookup` answers within `wait`, waited on through `handle`; no once `wait` is past.
/// Bounded, so a tab read's late answer is bounded too (`uia::LATE_WAIT`): a lookup still
/// queued behind a page search at the bound shows no address.
fn vouched_within(
    handle: &tokio::runtime::Handle,
    wait: std::time::Duration,
    lookup: impl std::future::Future<Output = Result<bool, String>>,
) -> bool {
    handle
        .block_on(async { tokio::time::timeout(wait, lookup).await })
        .ok()
        .and_then(Result::ok)
        .unwrap_or(false)
}

/// Both of the slow sources, asked once and answered together.
///
/// Two commands before, awaited one after the other, so a keystroke that got
/// past the debounce cost two round trips and the browser search did not start
/// until the file search had finished. They run at the same time now, and the
/// window appends one answer instead of two.
///
/// Still separate from `search_commands`, and deliberately: one spawns a
/// process and the other copies a browser's history, so the window shows what
/// the index knows first and lets these arrive after.
///
/// The files are handed to `files_first` the moment the file search ends, ahead of the pages and
/// tabs, so whatever waits for them (Enter on a typed address, CB2B M4) never waits on a
/// browser's history; none are handed when the file search failed ([`hand_back`]).
///
/// **With `pages_apart`, the pages answer on their own** (D250): handed there once both they and
/// the rest have answered, and the answer carries files and tabs without waiting for them, so a
/// keystroke whose pages wait for its summon's update of the history copies (D255) has its files
/// and tabs on screen meanwhile. Without it, the pages are in the answer.
pub async fn search_elsewhere(
    core: &'static crate::core::Core,
    query: String,
    files_first: Option<Box<dyn FnOnce(Vec<files::FileHit>) + Send>>,
    pages_apart: Option<Box<dyn FnOnce(Result<PagesFound, String>) + Send>>,
) -> Result<Elsewhere, String> {
    let mut files_first = files_first;
    let searching = &core.searching;
    let token = searching.begin();

    let (files_settings, browser_settings) = {
        let prefs = core.prefs.inner.lock().await;
        (prefs.files.clone(), prefs.browsers.clone())
    };

    // Cloned out of the guard so the snapshot can be handed to a task that
    // outlives this borrow.
    let catalog = std::sync::Arc::clone(&core.catalog.inner.load_full());

    /*
     * The Recent folder, read at most once every few seconds.
     *
     * Windows keeps a shortcut in it to everything that has been opened, which
     * is the one source that knows a file was worked on this morning without
     * Flashrail having watched anybody work. It is a directory listing rather than
     * an index, so it is held for the length of a summon rather than read per
     * keystroke, and the `Arc` is what makes taking it out of the cache a
     * pointer rather than three hundred strings.
     */
    let traces = core.fresh_traces.get(|| {
        std::sync::Arc::new(match files::recent_folder() {
            Some(folder) => files::traces(&folder, files::RECENT_MOST),
            None => Vec::new(),
        })
    });

    // Together rather than one after the other. Neither needs the other's
    // answer, and the browser search used to wait out the file search first.
    //
    // Timed one at a time rather than as a pair, which is the whole reason
    // they are separately named here: they run at the same time, so a total
    // for both would be whichever of them is slower and would never say which.
    let clock = &core.timings;
    // The same settings answer two questions here, so each half takes its own
    // copy rather than one borrowing while the other moves.
    let tab_settings = browser_settings.clone();
    // The pages on a task of their own (D250): they may wait for the summon's update of the
    // history copies, and the files and tabs never wait for them.
    let pages = tokio::spawn({
        let query = query.clone();
        async move {
            let _timing = clock.timing("browser pages");
            matching_pages(query, browser_settings, token, Reading::of(core)).await
        }
    });
    let (files, tabs) = tokio::join!(
        async {
            let _timing = clock.timing("files");
            let found = matching_files(
                core,
                &query,
                files_settings,
                catalog,
                traces,
                searching,
                token,
            )
            .await;
            hand_back(files_first.take(), &found);
            found
        },
        async {
            let _timing = clock.timing("browser tabs");
            matching_tabs(core, &query, tab_settings, searching, token).await
        },
    );

    // The rest has answered: the pages once they have.
    let pages = async move {
        match pages.await {
            Ok(Ok(pages)) => Ok(PagesFound { pages }),
            Ok(Err(err)) => Err(err),
            Err(err) => Err(format!("the browser search did not finish: {err}")),
        }
    };
    let pages = match pages_apart {
        Some(apart) => {
            tokio::spawn(async move { apart(pages.await) });
            Vec::new()
        }
        None => pages.await?.pages,
    };
    let (tabs, tabs_late) = tabs?;
    Ok(Elsewhere {
        files: files?,
        pages,
        tabs,
        tabs_late,
    })
}

/// Files matching a query, from Flashrail's index and from Everything.
async fn matching_files(
    core: &'static crate::core::Core,
    query: &str,
    settings: crate::preferences::FileSearch,
    catalog: std::sync::Arc<crate::catalog::Catalog>,
    traces: std::sync::Arc<Vec<files::Trace>>,
    searching: &crate::state::Searching,
    token: u64,
) -> Result<Vec<files::FileHit>, String> {
    let query = query.to_string();

    if !settings.enabled {
        return Ok(Vec::new());
    }

    let wanted = settings.max_results as usize;

    /*
     * What the query asked to look for inside the files themselves.
     *
     * Taken out here rather than inside the index, because it is the one
     * operator the index cannot answer: it holds names. What it does instead
     * is narrow the field to something worth opening, so the candidate list
     * is asked to be as wide as the content search is allowed to read rather
     * than as wide as the window will draw.
     */
    let bounds = crate::content::Bounds::default();
    let content = catalog::operators(&query).1.content().map(str::to_string);
    let looking_at = match content {
        Some(_) => wanted.max(bounds.files),
        None => wanted,
    };

    // Flashrail's own index first. It knows the folders somebody actually works in
    // and it answers in a few milliseconds without a second program being
    // installed, so it is the answer rather than the fallback.
    //
    // Narrowed by the same setting that narrows the other source. It says
    // "only show results in", and a filter that only applied to one of two
    // sources would be a setting that half worked, which is worse than one
    // that does not exist.
    let ours = catalog.search_with_options(
        query.trim(),
        looking_at,
        &settings.only_in,
        catalog::MatchOptions {
            match_path: settings.match_path,
            match_case: settings.match_case,
            regex: settings.regex,
        },
    );

    /*
     * Then what was open lately, which is a different question.
     *
     * The index answers "what is on this machine called that". The Recent
     * folder answers "what did you have open", and the two disagree often
     * enough to be worth both: a document under a folder nobody added as a
     * root is not in the index at all, and the thing somebody wants is usually
     * the thing they were just looking at.
     *
     * **A query that used an operator sits this out.** `ext:`, `size:` and
     * `date:` are questions about a file's metadata, answered from numbers the
     * index holds. The Recent folder holds shortcuts, so answering the same
     * question of it would mean opening every one of them and then asking the
     * disk about whatever each points at. Half-applying the operators would be
     * worse: a `size:>1mb` that quietly listed small files from one source is a
     * filter that cannot be trusted, which is worse than one that says less.
     */
    // A folder left out of the index is left out of file search: the Recent folder's answers
    // inside one are dropped too (Everything's, in `files::search_with`), by the scope the
    // index is wanted for now.
    let left_out = core.catalog.wanted.load().folded();
    let ours = if catalog::operators(&query).1.asked_for_nothing() {
        let lately =
            files::from_recent(&traces, query.trim(), wanted, &settings.only_in, &left_out);
        blend(ours, lately, query.trim(), wanted)
    } else {
        ours
    };

    /*
     * Then, only when asked, what is inside them.
     *
     * On a worker thread because it reads files, and carrying its own claim
     * to still being wanted so a query overtaken while it reads stops within
     * one file rather than finishing its two hundred. The bounds are in
     * `content`; what is decided here is only which files it looks at.
     */
    let ours = match content {
        None => ours,
        Some(needle) => {
            let claim = searching.claim(token);
            let paths: Vec<String> = ours.iter().map(|hit| hit.path.clone()).collect();

            let found = core
                .threads
                .lanes
                .contents
                .run_if(
                    || searching.is_current(token),
                    move || {
                        crate::content::matching(
                            &paths,
                            &needle,
                            bounds,
                            |path, most| crate::content::head_of(path, most),
                            || claim.still_wanted(),
                        )
                    },
                )
                .await
                .unwrap_or(Ok(Vec::new()))
                .map_err(|err| format!("looking inside those files failed: {err}"))?;

            /*
             * In the order the content search found them, which is the order
             * the index offered them, so a name that matched well stays above
             * one that matched poorly. The line goes on the row: it is what
             * says whether this is the right file, and the path is already
             * the thing every other file row shows.
             */
            let mut lines: std::collections::HashMap<String, String> =
                found.into_iter().map(|one| (one.path, one.line)).collect();

            ours.into_iter()
                .filter_map(|mut hit| {
                    let line = lines.remove(&hit.path)?;
                    hit.snippet = Some(line);
                    Some(hit)
                })
                .collect()
        }
    };

    /*
     * Our own index is a few milliseconds and has already run. The other one
     * is a different matter, so this is where an overtaken search stops.
     *
     * The rows found so far are still returned rather than thrown away: they
     * cost nothing more, and the window will discard them if it has moved on.
     */
    if !searching.is_current(token) {
        return Ok(ours.into_iter().take(wanted).collect());
    }

    // Then a whole-volume indexer, when one is running. It sees the rest of
    // the machine, which our index deliberately does not.
    let scoped = files::scope(&query, &settings.only_in);
    let theirs = files_from_everything(
        core,
        token,
        scoped,
        wanted,
        (settings.match_path, settings.match_case, settings.regex),
    )
    .await;

    Ok(merge(ours, theirs, wanted))
}

/// What a whole-volume indexer answers the keystroke `token` asked `scoped`, `wanted` hits at
/// most, with the match settings `matching` (path, case, regex): through `Lanes::files`, and
/// nothing once the keystroke is overtaken, its wait included, so its place in the lane goes
/// to the newer keystroke at once rather than after Everything's answer.
pub async fn files_from_everything(
    core: &'static crate::core::Core,
    token: u64,
    scoped: String,
    wanted: usize,
    matching: (bool, bool, bool),
) -> Vec<files::FileHit> {
    core.threads
        .lanes
        .files
        .run_if(
            || core.searching.is_current(token),
            move || {
                files::search_while(core, &scoped, wanted, matching, token, &|| {
                    core.searching.is_current(token)
                })
            },
        )
        .await
        .and_then(Result::ok)
        .unwrap_or_default()
}

/// Two ranked lists of files made into one ranking.
///
/// Not concatenated, and the difference matters. Flashrail's index and the Recent
/// folder both rank with `registry::match_name`, so their classes are directly
/// comparable, and putting one list after the other would sit a weak match from
/// the index above an exact one from the Recent folder. That is the same fault
/// `search_commands` had while open windows were a second list appended to the
/// results, and the note there says it: two lists concatenated is not a ranking.
///
/// The sort is stable and the index goes in first, so two rows of equal class
/// and equal length keep the index's own order and its tie-break on the path.
///
/// [`merge`] below is the other case and stays as it is: a whole-volume indexer
/// ranks by its own rules, which are not these, so its answers fill in after
/// rather than being sorted against them.
pub fn blend(
    ours: Vec<files::FileHit>,
    lately: Vec<files::FileHit>,
    query: &str,
    limit: usize,
) -> Vec<files::FileHit> {
    if lately.is_empty() {
        return ours.into_iter().take(limit).collect();
    }

    let needle: Vec<char> = query.to_lowercase().chars().collect();

    let mut ranked: Vec<(registry::MatchClass, usize, files::FileHit)> = ours
        .into_iter()
        .chain(lately)
        .map(|hit| {
            // A row that reached here matched at the source, so a miss means
            // the two are asking slightly different questions rather than that
            // the row is wrong. Last is the honest place for it.
            let class = registry::match_name(&needle, &hit.name)
                .map(|(class, _)| class)
                .unwrap_or(registry::MatchClass::TitleTypo);

            (class, hit.name.chars().count(), hit)
        })
        .collect();

    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(limit.min(ranked.len()));

    for (_, _, hit) in ranked {
        if out.len() >= limit {
            break;
        }

        if seen.insert(hit.path.to_lowercase()) {
            out.push(hit);
        }
    }

    out
}

/// Puts two sets of file results together without repeating anything.
///
/// Ours first and in its own order, because it ranks with the same code as
/// every other row and a whole-volume indexer has its own idea of relevance
/// that does not agree. Theirs fills the rest, which is where anything outside
/// the indexed folders comes from.
///
/// Paths are compared case-insensitively: Windows does, and the same file
/// arriving from both sources under different capitalisation would otherwise
/// be listed twice.
pub fn merge(
    ours: Vec<files::FileHit>,
    theirs: Vec<files::FileHit>,
    limit: usize,
) -> Vec<files::FileHit> {
    let mut seen: std::collections::HashSet<String> =
        ours.iter().map(|hit| hit.path.to_lowercase()).collect();
    let mut out = ours;

    for hit in theirs {
        if out.len() >= limit {
            break;
        }

        if seen.insert(hit.path.to_lowercase()) {
            out.push(hit);
        }
    }

    out.truncate(limit);
    out
}

/// Finishes a path somebody is part way through typing.
///
/// Reads one folder, which is why it is a command rather than something the
/// window works out: the window cannot see the disk, and asking the file
/// index instead would answer with names from anywhere rather than from the
/// folder that was actually typed.
pub fn complete_path(typed: String) -> Option<String> {
    crate::complete::complete(&typed)
}

/// [`complete_path`] with the folder read off the runtime's workers, one read per folder at a
/// time: a share that does not answer (a mapped drive letter can be one) holds the read for
/// SMB's whole timeout, and every Tab into that folder meanwhile waits on the same read. A slow
/// share's answer is used whenever it comes; a quit ends the wait with nothing.
pub async fn complete_path_off_the_workers(
    core: &'static crate::core::Core,
    typed: String,
) -> Option<String> {
    let typing = crate::complete::split(typed.trim())?;
    let folder = typing.folder.to_string();
    // Keyed as typed: two folders can differ only in case (WSL, a case-sensitive NTFS
    // folder); two spellings of one folder cost two reads. The read is the core's folder
    // table's, [`Core::folder_reads`](crate::core::Core::folder_reads).
    let names = core.folder_reads.of(&folder, folder.clone()).await?;
    crate::complete::finish(&typing, &names)
}

/// What is stopping file search from answering, if anything.
///
/// Asked when the launcher is summoned, not per keystroke. The answer only
/// changes when a program starts or stops, and rule 18 is about not paying for
/// answers nothing asked a new question about.
///
/// Returns nothing when file search is switched off, because then there is no
/// problem to report: somebody turned it off on purpose.
pub async fn file_search_missing(
    core: &'static crate::core::Core,
) -> Result<Option<files::Missing>, String> {
    let enabled = core.prefs.inner.lock().await.files.enabled;

    Ok(files::missing(
        enabled,
        core.catalog.inner.load().len(),
        busy(&core.catalog),
    ))
}

/// Whether Flashrail has finished looking at what is installed for the first time.
///
/// Asked on mount and again when Rust says the index changed, which is two
/// calls per session rather than anything that repeats. What it decides is one
/// sentence: an empty root list while this is true is "still reading what is
/// installed", and an empty root list once it is false is "no results for that
/// word". They look the same on screen and mean opposite things, and the wrong
/// one on a first run tells somebody there is nothing here.
pub fn index_building(core: &'static crate::core::Core) -> bool {
    core.registry
        .first_scan
        .load(std::sync::atomic::Ordering::Acquire)
}

/// Starts the whole-drive indexer that is already on this machine.
///
/// Its own command rather than a branch of `start_file_search`, which answers
/// the question "what is stopping file search from answering" and rightly says
/// nothing at all when Flashrail's own index is working. This is the other case:
/// file search answers, and there is still a program sitting closed that would
/// see the rest of the machine.
pub async fn start_everything(core: &'static crate::core::Core) -> Result<String, String> {
    files::start(core).map(|()| "Starting whole drive search.".to_string())
}

/// Whether the index is being rebuilt right now.
fn busy(catalog: &CatalogState) -> bool {
    catalog.building.load(std::sync::atomic::Ordering::Acquire)
}

/// Does whatever the thing standing in the way needs.
///
/// One command rather than two, because the launcher offers one row and the
/// row does the right thing. Which of the two it is was already decided by
/// [`files::missing`], and asking again here keeps the decision in one place.
///
/// Nothing here installs anything. It used to, and the row that ran it said
/// something else entirely while it did; see the `Absent` arm below.
pub async fn start_file_search(core: &'static crate::core::Core) -> Result<String, String> {
    let (state, catalog) = (&core.prefs, &core.catalog);
    let enabled = state.inner.lock().await.files.enabled;
    let indexed = catalog.inner.load().len();

    match files::missing(enabled, indexed, busy(catalog)) {
        Some(files::Missing::Indexing) => Ok("Still reading your files.".to_string()),
        None => Ok("File search is already working.".to_string()),
        Some(files::Missing::Asleep) => {
            files::start(core).map(|()| "Starting file search.".to_string())
        }
        /*
         * Flashrail's own index, turned on.
         *
         * This used to run winget and install Everything, a program the row
         * does not mention: it says "Flashrail is not indexing any folders" and
         * offers to set that up, and choosing it opened a console window
         * installing something else. A launcher row that installs third party
         * software without saying so is not a row anybody should be able to
         * press by accident.
         *
         * Flashrail has an index of its own and this is what it is for. Everything
         * is still used when it happens to be running, and adding it is a
         * choice somebody can make in Settings, where the drive list already
         * lives and where it can be described honestly.
         */
        Some(files::Missing::Absent) => turn_the_index_on(core).await,
    }
}

/// Turns Flashrail's own index on, as the row offered when it indexes no folders does: saved,
/// then the folders it covers watched and walked (`CatalogState::re_scope`, the watcher first),
/// unless a later change's scope already is applied.
#[doc(hidden)]
pub async fn turn_the_index_on(core: &'static crate::core::Core) -> Result<String, String> {
    let (state, catalog, watching) = (&core.prefs, &core.catalog, &core.watching);
    let (files, change) = {
        let mut prefs = state.inner.lock().await;
        let change = state
            .stamp(&prefs)
            .map_err(|err| format!("Could not save: {err}"))?;
        prefs.files.enabled = true;
        prefs.files.index = true;

        state
            .save(&prefs, change)
            .map_err(|err| format!("Could not save: {err}"))?;

        (prefs.files.clone(), change)
    };
    // Resolved against the disk off the preferences' lock and the runtime's workers.
    tokio::task::spawn_blocking(move || {
        catalog.re_scope(&core.threads, watching, change, files.indexed_scope());
    })
    .await
    .map_err(|err| format!("Could not read the folders: {err}"))?;

    Ok("Reading your files. This happens once.".to_string())
}

/// Every mounted drive, and whether Flashrail is indexing it.
///
/// Asked when the settings that show them are opened, never on a timer. A
/// drive appearing is something a person did, and they are looking at the
/// list when they do it.
pub async fn list_drives(
    core: &'static crate::core::Core,
) -> Result<Vec<crate::catalog::Drive>, String> {
    let roots = core.prefs.inner.lock().await.files.indexed_roots();

    Ok(crate::catalog::drives(&roots))
}

/// Starts or stops indexing one folder, and rebuilds either way.
///
/// One command for both directions because the settings offer one switch. What
/// it does is decided by what the folder is now, not by what the window
/// believed when it drew itself.
pub async fn index_folder(
    core: &'static crate::core::Core,
    path: String,
    wanted: bool,
) -> Result<Vec<String>, String> {
    let (state, catalog, watching) = (&core.prefs, &core.catalog, &core.watching);
    let path = path.trim().to_string();
    if path.is_empty() {
        return Err("No folder given.".to_string());
    }

    let (roots, snapshot, change) = {
        let mut prefs = state.inner.lock().await;
        let change = state
            .stamp(&prefs)
            .map_err(|err| format!("Could not save: {err}"))?;

        // Written into the list as it was given, but compared without case or
        // trailing separators, since `C:/` and `C:\` are the same folder and
        // adding both would index it twice.
        let already = prefs
            .files
            .roots
            .iter()
            .position(|root| crate::catalog::same_folder(root, &path));

        match (wanted, already) {
            (true, None) => prefs.files.roots.push(path),
            (false, Some(at)) => {
                prefs.files.roots.remove(at);
            }
            // Already as asked. Falling through would rebuild for nothing.
            _ => return Ok(prefs.files.roots.clone()),
        }

        // Empty means the home folder, which is not the same as indexing
        // nothing. Somebody who removes their last root means to stop, so it
        // is written down rather than left to be read as the default.
        if prefs.files.roots.is_empty() {
            prefs.files.index = false;
        } else {
            prefs.files.index = true;
        }

        // Reported rather than dropped. A change that cannot be written down
        // comes back on the next start, and silently indexing a folder
        // somebody removed is worse than saying the save failed.
        state
            .save(&prefs, change)
            .map_err(|err| format!("Could not save: {err}"))?;

        (prefs.files.clone(), prefs.clone(), change)
    };

    // Resolved against the disk on the blocking pool, not on a runtime worker. The watcher
    // follows the folders. Without this it kept watching whatever the list held at startup, so
    // a folder added here was walked once and then never noticed again, and a folder removed
    // went on waking the index up. Unless a later change's scope already is applied.
    let listed = roots.roots.clone();
    tokio::task::spawn_blocking(move || {
        let indexed = roots.indexed_scope();
        catalog.re_scope(&core.threads, watching, change, indexed);
    })
    .await
    .map_err(|err| format!("Could not read the folders: {err}"))?;

    core.bus
        .publish::<crate::commands::settings::PreferencesChanged>(snapshot);

    Ok(listed)
}

/// Opens a file or folder in its default application.
pub async fn open_path(core: &'static crate::core::Core, path: String) -> Result<(), String> {
    // The extension host reaches this one, so the argument is whatever an
    // extension put in an action, and an extension is third-party code.
    crate::reach::open(core, &path, None)
}

/// What a search outside the index hands back on its own as soon as its file search ends
/// (`first`), however it ended: the files, or none on an error, so an Enter held for the files
/// never waits on the browsers (CB3 m5). The error is the whole answer's.
fn hand_back(
    first: Option<Box<dyn FnOnce(Vec<files::FileHit>) + Send>>,
    found: &Result<Vec<files::FileHit>, String>,
) {
    if let Some(first) = first {
        first(found.as_ref().map_or_else(|_| Vec::new(), Clone::clone));
    }
}

#[cfg(test)]
mod tests {
    use super::{splice_suggestions, TabRow};
    use crate::registry::{CommandRecord, MatchClass, RankedCommand};

    /// One Edge profile's history (holding `https://before.example/`) in a folder of a case's
    /// own, its copies beside it, searched for "example" with history on, on lanes of the case's
    /// own.
    struct Bench {
        runtime: tokio::runtime::Runtime,
        _dir: tempfile::TempDir,
        history: std::path::PathBuf,
        copies: &'static crate::browsers::Copies,
        searching: &'static crate::state::Searching,
        reading: super::Reading,
    }

    impl Bench {
        fn new() -> Bench {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("a runtime");
            let dir = tempfile::tempdir().expect("a folder");
            let history = dir.path().join("History");
            visit(&history, "https://before.example/");
            let profile = crate::browsers::Profile {
                browser: "Edge".to_string(),
                family: crate::browsers::Family::Chromium,
                name: "Default".to_string(),
                program: None,
                history: Some(history.clone()),
                bookmarks: None,
            };
            let copies: &'static crate::browsers::Copies = Box::leak(Box::default());
            let searching: &'static crate::state::Searching = Box::leak(Box::default());
            let reading = super::Reading {
                scratch: dir.path().join("copies"),
                copies,
                searching,
                pages: crate::threads::Lane::new("page search", 1),
                updates: crate::threads::Lane::new("history update", 1),
                profiles: std::sync::Arc::new(move || vec![profile.clone()]),
            };
            Bench {
                runtime,
                _dir: dir,
                history,
                copies,
                searching,
                reading,
            }
        }

        /// The page search for "example" as the keystroke `token` asks it.
        fn search(
            &self,
            token: u64,
        ) -> impl std::future::Future<Output = Result<Vec<crate::browsers::Hit>, String>> + Send + 'static
        {
            let settings = crate::preferences::Browsers {
                enabled: true,
                history: true,
                bookmarks: false,
                ..Default::default()
            };
            super::matching_pages("example".into(), settings, token, self.reading.clone())
        }

        /// The copies this summon's searches would read, made fresh by the summon's update
        /// itself rather than through a page search (CB4C M6), so a case whose page search is
        /// sabotaged still starts from a copy and reaches its own assertion.
        fn seed(&self) {
            let summon = self.copies.summon();
            let want = crate::browsers::Want {
                history: true,
                bookmarks: false,
            };
            let behind = crate::browsers::behind_in(
                &(self.reading.profiles)(),
                want,
                &self.reading.scratch,
                self.copies,
                summon,
            );
            assert!(!behind.is_empty(), "nothing of the history was behind");
            assert!(
                crate::browsers::freshen(&behind, &self.reading.scratch, self.copies, summon),
                "the summon's update was stopped"
            );
        }

        /// How many files the copies' folder holds, at any depth.
        fn copied(&self) -> usize {
            fn under(path: &std::path::Path) -> usize {
                std::fs::read_dir(path).map_or(0, |entries| {
                    entries
                        .flatten()
                        .map(|entry| {
                            let path = entry.path();
                            if path.is_dir() {
                                under(&path)
                            } else {
                                1
                            }
                        })
                        .sum()
                })
            }
            under(&self.reading.scratch)
        }

        /// What the page search `pages` answered, within 10 s.
        fn answered(
            &self,
            pages: tokio::task::JoinHandle<Result<Vec<crate::browsers::Hit>, String>>,
        ) -> Vec<String> {
            let hits = self
                .runtime
                .block_on(async {
                    tokio::time::timeout(std::time::Duration::from_secs(10), pages).await
                })
                .expect("a page search never answered")
                .expect("ran")
                .expect("searched");
            hits.into_iter().map(|hit| hit.url).collect()
        }

        /// `lane` held by a job of the case's until the sender it answers is sent to or dropped.
        fn hold(
            &self,
            lane: &crate::threads::Lane,
        ) -> (
            std::sync::mpsc::Sender<()>,
            tokio::task::JoinHandle<Result<(), String>>,
        ) {
            let (held, holding) = std::sync::mpsc::channel::<()>();
            let (go, release) = std::sync::mpsc::channel::<()>();
            let lane = lane.clone();
            let job = self.runtime.spawn(async move {
                lane.run(move || {
                    let _ = held.send(());
                    let _ = release.recv_timeout(std::time::Duration::from_secs(30));
                })
                .await
            });
            holding
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("the lane held");
            (go, job)
        }

        /// The held lane let go.
        fn release(
            &self,
            (go, job): (
                std::sync::mpsc::Sender<()>,
                tokio::task::JoinHandle<Result<(), String>>,
            ),
        ) {
            let _ = go.send(());
            self.runtime.block_on(job).expect("ran").expect("the hold");
        }

        /// Whether a job on `lane` answers within `wait`.
        fn answers_within(&self, lane: &crate::threads::Lane, wait: std::time::Duration) -> bool {
            self.runtime
                .block_on(async { tokio::time::timeout(wait, lane.run(|| ())).await })
                .is_ok()
        }
    }

    /// A visit to `url` written into the Chromium history at `path` (a rollback journal).
    fn visit(path: &std::path::Path, url: &str) {
        let db = rusqlite::Connection::open(path).expect("a history");
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS urls (id INTEGER PRIMARY KEY, url TEXT, title TEXT, visit_count INTEGER);",
        )
        .expect("its table");
        db.execute(
            "INSERT INTO urls (url, title, visit_count) VALUES (?1, ?1, 1)",
            [url],
        )
        .expect("a visit");
    }

    /// **A keystroke's pages wait for its summon's update, off the lane a tab check uses, and
    /// answer from the fresh copy** (D250, D255): with the updates' lane held, the summon's first
    /// keystroke does not answer its pages, its update is counted, and a tab's address check on
    /// the page searches' lane answers meanwhile; a second keystroke waits too, counting no
    /// update of its own, the lane still free; let go, the update makes the copy fresh and the
    /// second keystroke's pages hold the visit made since, while the first, overtaken, reads
    /// nothing.
    #[test]
    fn a_keystroke_during_an_update_waits_for_it_off_the_lane_a_tab_check_uses() {
        use std::time::Duration;
        let bench = Bench::new();
        let (copies, searching) = (bench.copies, bench.searching);

        // A first copy, made by its summon's update; then a visit, and the next summon.
        bench.seed();
        copies.forget();
        visit(&bench.history, "https://during.example/");
        let summon = copies.summon();

        let updates = bench.hold(&bench.reading.updates);
        let one = bench.runtime.spawn(bench.search(searching.begin()));
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            !one.is_finished(),
            "a keystroke's pages answered before its summon's update"
        );
        assert_eq!(copies.updates(summon), 1, "the update was not counted once");
        let (lookup, scratch) = (
            bench.reading.profiles.clone(),
            bench.reading.scratch.clone(),
        );
        let forms = crate::uia::history_forms("https://before.example/");
        let vouched = bench.runtime.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(1),
                bench.reading.pages.run(move || {
                    crate::browsers::visited_in(&lookup(), "Edge", &forms, &scratch, copies)
                }),
            )
            .await
        });
        assert_eq!(
            vouched,
            Ok(Ok(true)),
            "a tab's address check waited behind the update"
        );

        let two = bench.runtime.spawn(bench.search(searching.begin()));
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            !two.is_finished(),
            "a keystroke during the update read the copy behind"
        );
        assert_eq!(
            copies.updates(summon),
            1,
            "a keystroke during the update counted an update of its own"
        );
        assert!(
            bench.answers_within(&bench.reading.pages, Duration::from_secs(2)),
            "a keystroke waiting for the update held the page searches' lane"
        );

        bench.release(updates);
        let second = bench.answered(two);
        assert!(
            second.contains(&"https://during.example/".to_string()),
            "the second keystroke's pages are not the fresh copy's: {second:?}"
        );
        assert_eq!(
            bench.answered(one),
            Vec::<String>::new(),
            "a search overtaken read its pages"
        );
    }

    /// **A page deleted from the browser's history since the last copy never appears on the
    /// summon's first keystroke** (D255): the copy made last summon holds it; the next summon's
    /// first search makes the copy fresh before it reads, so the page is never shown. The first
    /// copy is made by the summon's update directly (CB4C M6), so a search that reads without
    /// waiting for its update reads that copy and fails here, at the deleted page.
    #[test]
    fn a_page_deleted_since_the_last_copy_never_appears_on_the_first_keystroke() {
        let bench = Bench::new();
        let (copies, searching) = (bench.copies, bench.searching);
        visit(&bench.history, "https://deleted.example/");
        bench.seed();
        copies.forget();
        rusqlite::Connection::open(&bench.history)
            .and_then(|db| {
                db.execute(
                    "DELETE FROM urls WHERE url = 'https://deleted.example/'",
                    [],
                )
            })
            .expect("the page deleted");
        let next = bench.runtime.spawn(bench.search(searching.begin()));
        let pages = bench.answered(next);
        assert!(
            !pages.contains(&"https://deleted.example/".to_string()),
            "a page deleted from the browser's history appeared on the summon's first keystroke: \
             {pages:?}"
        );
        assert!(
            pages.contains(&"https://before.example/".to_string()),
            "{pages:?}"
        );
    }

    /// **A search whose summon ends during its update's last making reads nothing** (CB4B M3): a
    /// read of the copy (a second hold on its lock) keeps the update's making waiting; the summon
    /// ends meanwhile, after the update's own check before the copy, and the read is let go. The
    /// making goes on, and the search, asked again whether it is wanted before it reads, answers
    /// nothing. A hide moves no search token, so the summon is the only stop here.
    #[test]
    fn a_search_whose_summon_ends_during_its_update_reads_nothing() {
        use std::time::Duration;
        let bench = Bench::new();
        let (copies, searching) = (bench.copies, bench.searching);
        let first = bench.runtime.spawn(bench.search(searching.begin()));
        assert_eq!(bench.answered(first), ["https://before.example/"]);
        copies.forget();
        visit(&bench.history, "https://during.example/");
        let summon = copies.summon();

        let read = crate::browsers::held_by_a_case(&bench.history, &bench.reading.scratch, false)
            .expect("a read of the copy");
        let search = bench.runtime.spawn(bench.search(searching.begin()));
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            copies.updating(summon) && !search.is_finished(),
            "the update did not wait for the read"
        );
        copies.forget();
        drop(read);
        assert_eq!(
            bench.answered(search),
            Vec::<String>::new(),
            "a search read on after its summon ended during its update"
        );
    }

    /// **A search that begins after the hide copies and reads nothing** (CB4C M3): the hide
    /// begins a summon count of its own, and a search typed into the hidden launcher takes that
    /// count; it answers no pages and makes no copy of the history. The next summon's search
    /// copies and reads as ever.
    #[test]
    fn a_search_begun_after_the_hide_copies_and_reads_nothing() {
        let bench = Bench::new();
        let (copies, searching) = (bench.copies, bench.searching);
        copies.summoned();
        copies.hidden();
        let search = bench.runtime.spawn(bench.search(searching.begin()));
        assert_eq!(
            bench.answered(search),
            Vec::<String>::new(),
            "a search on a hidden launcher read its pages"
        );
        assert_eq!(
            bench.copied(),
            0,
            "a search on a hidden launcher copied the history"
        );
        copies.summoned();
        let next = bench.runtime.spawn(bench.search(searching.begin()));
        assert_eq!(bench.answered(next), ["https://before.example/"]);
    }

    /// **A search whose summon ends while it waits for its lane reads nothing** (CB4B m2): the
    /// copy fresh for the summon, a keystroke queued behind a held page lane; the summon ends,
    /// the lane is let go, and the search, asked on its turn whether it is still wanted, reads
    /// nothing, though nothing it would read is behind.
    #[test]
    fn a_search_whose_summon_ends_while_it_waits_for_its_lane_reads_nothing() {
        use std::time::Duration;
        let bench = Bench::new();
        let (copies, searching) = (bench.copies, bench.searching);
        let first = bench.runtime.spawn(bench.search(searching.begin()));
        assert_eq!(bench.answered(first), ["https://before.example/"]);

        let pages = bench.hold(&bench.reading.pages);
        let search = bench.runtime.spawn(bench.search(searching.begin()));
        std::thread::sleep(Duration::from_millis(200));
        copies.forget();
        bench.release(pages);
        assert_eq!(
            bench.answered(search),
            Vec::<String>::new(),
            "a search read on after its summon ended while it waited for its lane"
        );
    }

    /// **A keystroke queued on the lane before the update it should wait for began still waits
    /// for it** (D250): two searches of one summon queue behind a held page lane before either
    /// has looked; let go with the updates' lane held, the first counts its update before giving
    /// the lane back, so the second, on its turn, gives the lane back and waits rather than
    /// counting an update of its own; neither answers before the update; let go, both answer the
    /// fresh copy's pages.
    #[test]
    fn a_keystroke_queued_before_an_update_began_still_waits_for_it() {
        use std::time::Duration;
        let bench = Bench::new();
        let (copies, searching) = (bench.copies, bench.searching);
        let first = bench.runtime.spawn(bench.search(searching.begin()));
        assert_eq!(bench.answered(first), ["https://before.example/"]);
        copies.forget();
        visit(&bench.history, "https://during.example/");
        let summon = copies.summon();

        let updates = bench.hold(&bench.reading.updates);
        let pages = bench.hold(&bench.reading.pages);
        // One token for both, so neither is overtaken: two asks of the same search.
        let token = searching.begin();
        let one = bench.runtime.spawn(bench.search(token));
        let two = bench.runtime.spawn(bench.search(token));
        std::thread::sleep(Duration::from_millis(200));
        bench.release(pages);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(
            copies.updates(summon),
            1,
            "the two searches did not count one update between them"
        );
        assert!(
            !one.is_finished() && !two.is_finished(),
            "a search answered before its summon's update"
        );
        bench.release(updates);
        for pages in [bench.answered(one), bench.answered(two)] {
            assert!(
                pages.contains(&"https://during.example/".to_string()),
                "a search that waited did not read the fresh copy: {pages:?}"
            );
        }
    }

    /// Every heading of `filed`'s rows, in order.
    fn headings(filed: super::Filed) -> Vec<Option<&'static str>> {
        (0..filed.total).map(|at| filed.heading(at)).collect()
    }

    /// **A suggestion spliced into the Results list puts "More Results" under it** (SECTION-CS
    /// 2.5, SECTION-CS-SORT 2.9): an answer keeps its own heading, the index's rows above the
    /// line are Results, the suggestion its own, the rows below it More Results.
    #[test]
    fn a_gated_row_sits_above_the_rows_under_the_line() {
        let filed = super::Filed {
            typed: true,
            ahead: 1,
            above: 2,
            below: 2,
            total: 6,
        };
        assert_eq!(
            headings(filed),
            [
                None,
                Some("Results"),
                Some("Results"),
                None,
                Some("More Results"),
                Some("More Results")
            ]
        );
    }

    /// **With nothing above the line the suggestion leads and the rows after it are Results.**
    #[test]
    fn rows_after_a_leading_suggestion_are_results() {
        let filed = super::Filed {
            typed: true,
            ahead: 0,
            above: 0,
            below: 2,
            total: 3,
        };
        assert_eq!(headings(filed), [None, Some("Results"), Some("Results")]);
    }

    /// **With nothing spliced there is one Results list, and the empty query keeps its kinds.**
    #[test]
    fn one_results_list_with_nothing_spliced() {
        let filed = super::Filed {
            typed: true,
            ahead: 0,
            above: 1,
            below: 2,
            total: 3,
        };
        assert_eq!(headings(filed), [Some("Results"); 3]);
        let empty = super::Filed {
            typed: false,
            ..filed
        };
        assert_eq!(headings(empty), [None; 3]);
    }

    /// **A row with no points is under the line** (R2 m1): one built by another source and
    /// handed to the splice is never strong, so a suggestion goes above it.
    #[test]
    fn a_row_with_no_points_is_under_the_line() {
        let rows = crate::registry::search_root(
            &[crate::registry::app_record(
                "Fax Viewer",
                "C:/fax.exe",
                None,
                "Application",
            )],
            "fax",
            &crate::registry::Frecency::default(),
            &crate::registry::Aliases::default(),
            0,
            10,
            crate::registry::Excluded::none(),
            &[],
        );
        assert!(
            crate::registry::is_strong(rows[0].class),
            "a title that starts with it"
        );
        let mut results = rows;
        let mut weak = results[0].clone();
        weak.class = crate::registry::MatchClass::TitleSubsequence;
        weak.command.id = "other:weak".into();
        results.push(weak);
        let mut offered = results[0].clone();
        offered.command.id = "emoji:fax".into();
        super::splice_suggestions(&mut results, vec![offered]);
        let ids: Vec<&str> = results.iter().map(|r| r.command.id.as_str()).collect();
        assert_eq!(ids[1], "emoji:fax", "{ids:?}");
    }

    /// **The files are handed back however the file search ended** (CB3 m5): its files, or
    /// none when it failed, never nothing at all, so an Enter held for them ends with the files.
    #[test]
    fn the_files_are_handed_back_when_the_file_search_fails() {
        let handed = std::sync::Arc::new(std::sync::Mutex::new(None));
        let hand = |into: &std::sync::Arc<std::sync::Mutex<Option<usize>>>| {
            let into = std::sync::Arc::clone(into);
            Some(Box::new(move |hits: Vec<crate::files::FileHit>| {
                *into.lock().expect("handed") = Some(hits.len());
            })
                as Box<dyn FnOnce(Vec<crate::files::FileHit>) + Send>)
        };
        super::hand_back(
            hand(&handed),
            &Err("looking inside those files failed".into()),
        );
        assert_eq!(
            *handed.lock().expect("handed"),
            Some(0),
            "nothing was handed back"
        );
        let hit = crate::files::FileHit {
            name: "a.txt".into(),
            path: r"C:\a.txt".into(),
            is_dir: false,
            snippet: None,
        };
        super::hand_back(hand(&handed), &Ok(vec![hit]));
        assert_eq!(*handed.lock().expect("handed"), Some(1));
    }

    /// **A vouch waits a bounded time** (L1FIX7 M11): a lookup that would answer yes only after
    /// 3 s, waited 200 ms, is a no, given within a second; one that answers at once is heard.
    #[test]
    fn a_vouch_for_an_address_gives_up_at_its_bound() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a runtime");
        let wait = std::time::Duration::from_millis(200);
        let began = std::time::Instant::now();
        let late = async {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            Ok(true)
        };
        assert!(
            !super::vouched_within(runtime.handle(), wait, late),
            "a late yes was taken"
        );
        assert!(
            began.elapsed() < std::time::Duration::from_secs(1),
            "the vouch waited {:?}",
            began.elapsed()
        );
        assert!(super::vouched_within(runtime.handle(), wait, async {
            Ok(true)
        }));
    }

    /// A row's entrypoint is read back by the action that runs it.
    ///
    /// The one seam in this feature where a mistake is silent: the row is
    /// written here and parsed in `flashrail.browser.tab.focus`, and if the two
    /// disagree the row is simply refused with "is not a tab". Both sides are
    /// `Where`'s own, which is what this holds in place.
    #[test]
    fn a_tab_row_carries_something_the_action_can_read_back() {
        for title in [
            "Plain",
            "",
            // Chromium's real tab names, colons and all.
            "Alpha Tab - Memory usage - 21.0 MB",
            "Comparing v3.17.16...v3.18.0 \u{b7} cline/cline",
            "12:34:56",
        ] {
            let tab = crate::uia::Tab {
                browser: "Zen".to_string(),
                program: None,
                window: -4242,
                index: 9,
                title: title.to_string(),
                active: true,
                address: None,
                id: String::new(),
                key: "42.16190184.4.0.0.753".to_string(),
            };

            let located = tab.located();
            let row = TabRow::from(tab);

            assert_eq!(
                crate::uia::Where::parse(&row.entrypoint),
                Some(located),
                "the row written for {title:?} is not one the action can read"
            );
        }
    }

    /// An open tab's row says its address when its window's address field gave one (the tab in
    /// front). The pages the query found are never used, even under the same title, so the row
    /// says the same whatever was typed; a tab whose address is not known says its browser's
    /// name.
    #[test]
    fn a_tab_says_its_address_whatever_the_query_found() {
        let tab = |title: &str, front: Option<&str>| {
            TabRow::from(crate::uia::Tab {
                browser: "Edge".to_string(),
                program: None,
                window: 7,
                index: 0,
                title: title.to_string(),
                active: front.is_some(),
                address: front.map(str::to_string),
                id: String::new(),
                key: String::new(),
            })
        };
        let tabs = vec![
            tab("Board", Some("https://board.example/")),
            tab("Inbox", None),
            tab("Drafts", None),
        ];
        let found = super::Elsewhere {
            files: Vec::new(),
            // What the query found, under the same title as a tab with no address.
            pages: vec![crate::browsers::Hit {
                title: "Drafts".to_string(),
                url: "https://other.example/drafts".to_string(),
                browser: "Edge".to_string(),
                bookmark: false,
                visits: 3,
                icon: None,
            }],
            tabs_late: false,
            tabs,
        };
        let said = |query: &str| -> Vec<(String, String)> {
            found
                .rows(query)
                .into_iter()
                .filter(|row| row.mode == "browser-tab")
                .map(|row| (row.title, row.subtitle))
                .collect()
        };
        let words = |title: &str, subtitle: &str| (title.to_string(), subtitle.to_string());
        assert_eq!(
            said(""),
            [
                words("Board", "Edge \u{b7} https://board.example/"),
                words("Inbox", "Edge"),
                words("Drafts", "Edge"),
            ]
        );
        assert_eq!(said("dra"), said(""), "the words changed with the query");
    }

    /// A tab with no identifier still produces a readable row.
    ///
    /// The fallback path, which is what a browser that will not name its own
    /// elements gets. An empty field in the middle of a written record is
    /// exactly the case a parser gets wrong.
    #[test]
    fn a_tab_the_browser_would_not_name_still_writes_a_row() {
        let tab = crate::uia::Tab {
            browser: "Chrome".to_string(),
            program: Some(r"C:\chrome.exe".to_string()),
            window: 7,
            index: 0,
            title: "Inbox".to_string(),
            active: false,
            address: None,
            id: String::new(),
            key: String::new(),
        };

        let located = tab.located();
        let row = TabRow::from(tab);

        assert_eq!(crate::uia::Where::parse(&row.entrypoint), Some(located));
        assert_eq!(row.id, "browser-tab:7:");
    }

    /// A result that matched by name, or one that merely matched.
    ///
    /// `ExactTitle` and `TitleSubsequence` are the two sides of `is_strong`,
    /// which is the only thing the placement rule reads.
    fn result(id: &str, strong: bool) -> RankedCommand {
        RankedCommand {
            class: if strong {
                MatchClass::ExactTitle
            } else {
                MatchClass::TitleSubsequence
            },
            score: 0,
            matched: Vec::new(),
            command: CommandRecord {
                tuning: Default::default(),
                id: id.to_string(),
                extension: "test".into(),
                extension_title: "Test".into(),
                command: "run".into(),
                title: id.to_string(),
                subtitle: String::new(),
                description: String::new(),
                mode: "app".into(),
                entrypoint: String::new(),
                keywords: Vec::new(),
                icon: None,
                panel: None,
                preferences: serde_json::Value::Null,
                manifest: None,
                toggle: None,
            },
        }
    }

    fn ids(rows: &[RankedCommand]) -> Vec<String> {
        rows.iter().map(|row| row.command.id.clone()).collect()
    }

    #[test]
    fn results_found_by_name_keep_the_top() {
        let mut results = vec![
            result("named", true),
            result("named too", true),
            result("loose", false),
        ];

        splice_suggestions(&mut results, vec![result("emoji", true)]);

        assert_eq!(ids(&results), ["named", "named too", "emoji", "loose"]);
    }

    /// The measurement this exists for.
    ///
    /// Typing `tada` matched eighty-four things in the index, every one a
    /// coincidence of spelling, and the emoji somebody had plainly named
    /// landed eighty-fifth, where Enter opened a Flashrail setting instead.
    #[test]
    fn when_the_index_only_half_recognised_the_query_the_named_result_leads() {
        let mut results: Vec<RankedCommand> = (0..84)
            .map(|n| result(&format!("loose {n}"), false))
            .collect();

        splice_suggestions(&mut results, vec![result("emoji", true)]);

        assert_eq!(ids(&results)[0], "emoji");
    }

    #[test]
    fn with_nothing_to_add_nothing_moves() {
        let mut results = vec![result("a", false), result("b", false)];

        splice_suggestions(&mut results, Vec::new());

        assert_eq!(ids(&results), ["a", "b"]);
    }

    #[test]
    fn an_empty_list_is_just_the_suggestions() {
        let mut results = Vec::new();

        splice_suggestions(&mut results, vec![result("emoji", true)]);

        assert_eq!(ids(&results), ["emoji"]);
    }

    #[test]
    fn neither_list_is_reordered_within_itself() {
        let mut results = vec![
            result("s1", true),
            result("s2", true),
            result("w1", false),
            result("w2", false),
        ];

        splice_suggestions(&mut results, vec![result("e1", true), result("e2", true)]);

        assert_eq!(ids(&results), ["s1", "s2", "e1", "e2", "w1", "w2"]);
    }

    /// **This is also why the out-of-date row is inserted rather than spliced.**
    ///
    /// With nothing typed, `search_excluding` classes every row `ExactTitle`,
    /// so the root list is entirely strong and this case is the one that
    /// applies. A row whose whole purpose is to be the first thing seen would
    /// be the last, and nothing about the calling code would look wrong.
    #[test]
    fn everything_strong_means_the_suggestions_go_last() {
        // Nothing to get above, so they read after what was asked for.
        let mut results = vec![result("a", true), result("b", true)];

        splice_suggestions(&mut results, vec![result("e", true)]);

        assert_eq!(ids(&results), ["a", "b", "e"]);
    }

    /// The property.
    ///
    /// A merge that drops a result is worse than one that orders them oddly,
    /// and much harder to notice.
    #[test]
    fn nothing_is_lost_whatever_the_mix() {
        let mut results = vec![
            result("a", true),
            result("b", false),
            result("c", true),
            result("d", false),
        ];

        splice_suggestions(&mut results, vec![result("e", true), result("f", true)]);

        assert_eq!(results.len(), 6);
        for id in ["a", "b", "c", "d", "e", "f"] {
            assert!(
                ids(&results).iter().any(|had| had == id),
                "{id} was dropped by the merge"
            );
        }
    }
}
