# Language preview

In **Settings**, select **Language** and choose **Save settings**. Drift remembers the selection in your profile. Select **en** to return to English. Profiles from earlier builds and unknown locale codes default to English.

The current translation set covers the library filters, transfer states, all history columns, grouping, statistics, recording limits, quality selection, download controls, disk warnings, checksum results, tray actions, notification titles, and parts of setup, settings, queue scheduling and the site wizard. Some labels, errors, help and number formatting still use English. The preview includes 31 catalogs covering 30 languages, with Simplified and Traditional Chinese in separate catalogs. These are draft translations awaiting review.

## Dates and numbers

The history table uses local time, a Gregorian date in the selected language’s field order and a 24-hour clock. Counts, percentages, sizes and transfer rates use local digits and separators. File sizes keep their binary units. Changing the display language leaves filenames, byte offsets, editable settings and network data intact.

Run `node tools/locale_formats.cjs` with full ICU after adding a language. Review the generated changes in [formats.rs](../crates/drift-ui/src/formats.rs) before committing. Drift uses these conventions offline.

## Fonts and layout

The library moves to the right for Arabic, Hebrew, Persian and Urdu. The renderer adjusts the display order of translated static labels. Native menus and notifications receive the original text order so the operating system can shape the text. Editable text, filenames, URLs and API values retain their original data. Mixed-direction text, Indic shaping and screen readers still need review on each platform.

Missing glyphs can appear as boxes. On Debian and Ubuntu, check for the system packages `fonts-noto-cjk`, `fonts-noto-core` and `fonts-dejavu-core`. Windows and macOS builds try system fonts for the selected language. The app does not download font packs.

## Reviewing a translation

1. Edit the matching file beside [the English catalog](../crates/drift-ui/locales/en.ftl). Keep every identifier from `en.ftl` and use a single line for each fixed label. Register new languages in [languages.rs](../crates/drift-core/src/languages.rs).
   Edit [count messages](../crates/drift-ui/counts/en.ftl) for the number of selected downloads and copied links. Fluent chooses the grammatical form using `$count`. Use `$formatted` for the visible number. Languages with invariant wording can omit the selector.
2. Run `cargo test --locked -p drift-ui` to parse and format every message. Run `cargo test --locked change_language_and_render_catalogs` to exercise language changes while displaying a queue and opening Add download.
3. Check the library, table, action buttons and dialogs at 100%, 150% and 200% scale. Try the expanded English test locale `en-XA` to spot narrow controls. Verify keyboard focus and reading order, especially for right-to-left languages.
4. Report clipped labels, missing characters and confusing wording with the locale, operating system, text scale, current label and suggested wording. Use synthetic filenames in screenshots.

## Offline help and quick starts

Choose **Quick start by language** in the offline manual. Select a language for three steps to start a download. Expand any of 15 topics below the steps for settings, examples and troubleshooting. To check a file, for instance, expand **Verify checksum** and compare the result with the publisher’s value.

Press **F1** in the desktop library (or your assigned help key) to see the same reference under the keyboard shortcuts. This works without a network connection. Shortcut descriptions and the detailed English chapters are still in English.

Both versions use [one topic index](../crates/drift-ui/topics.json). Each entry pairs a topic identifier with a list of control identifiers and their explanations. Use identifiers from the English catalog. The builder and desktop test check the references. The explanations are drafts and need review by fluent readers. To correct a guide, update [the quick start text](site/quickstart.json) and rebuild the manual with `python3 tools/build_docs.py`. The builder checks that each catalog has a guide and that each referenced button exists.


## Find labels that still need work

Run `python3 tools/locale_coverage.py --list` from the repository root to list direct English labels and their source locations. This inventory checks common desktop widget calls. The total includes a separate count of fixed names, file formats and syntax examples. Leave these intact. Review each candidate in context. Names such as ZIP and WARC may stay unchanged. CI checks each registered catalog against the English identifiers. It rejects duplicate identifiers, ambiguous English keys, empty labels and explicit direction overrides. It rejects untranslated direct labels in the scanned widget calls. It also checks that examples such as time zone names, login commands and tool names survive translation. Use `tr()` and add the same identifier to every catalog. For an invariant code example, keep its syntax separate from the localized explanation.

The scan omits dynamic text, some helper functions, browser controls and errors from the engine. Its counts cannot certify the 95% translation target. Test the running application with native speakers, especially for text direction, mixed scripts and wrapping.
