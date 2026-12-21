# Rust replacements for Anki import and FSRS scheduling

Scope: `server/src/socra_server/adapters/{anki_package,fsrs_scheduler,zstd_codec,deck_store,review_file}.py`,
`domain/spaced_repetition.py`, `pyproject.toml` (`fsrs>=6.3,<7`).
Date of research: 2026-12-20. Tags: **[V]** verified in a primary source or by running code; **[I]** inference; **[G]** gap.
Code I ran lives only in `/tmp` (py-fsrs 6.3.0 wheel from PyPI, small `serde_json` probe); nothing in the repo was changed except this file.

## 0. Summary

| Python dependency | Recommended Rust | Fit |
|---|---|---|
| `fsrs` 6.3 (`Scheduler`, `Card`) | **Port `fsrs/scheduler.py` + `card.py` by hand** (about 300 lines of math, MIT). Use `fsrs` crate only as a cross-check oracle for the memory-state formulas. | `fsrs` crate: **partial** (math only, no `Card`/steps/fuzz/state machine). `rs-fsrs`: **none** (FSRS-5, 19 weights). |
| `zipfile` | `zip` | good |
| `sqlite3` | `rusqlite` (`bundled`, `collation`, `hooks`; optionally `serialize`) | good |
| `zstandard` / `compression.zstd` | `zstd` (C binding) or `ruzstd` (pure Rust) | good |
| hand-written protobuf reader | keep hand-written (about 30 lines) or `prost` | good |
| Anki rslib as a library | not usable | none |
| `json` byte-identical output | `serde_json` + custom `Formatter` + hand-written datetime and float handling | good, with traps in section 3 |

## 1. FSRS

### 1.1 How Socra uses py-fsrs [V, read from the repo]

- `Scheduler(enable_fuzzing=True)` with everything else default; `Scheduler.review_card(card, rating, review_datetime=now)` is the only scheduling call.
- `Card(card_id=0, due=now)` for a new card; `Card.from_dict(dict)`; `Card.to_dict()` is stored as-is.
- `Rating`: correct=Good, partial=Hard, incorrect=Again. Easy is never used.
- `State.Learning/Review/Relearning`, `card.step`, `card.stability`, `card.difficulty`, `card.due`, `card.last_review`.
- The `ReviewLog` returned is discarded. `Scheduler.get_card_retrievability` is not used.
- Anything malformed counts as a new card (`fsrs_scheduler.py::_parse_card`, `_check_state_fields`).

### 1.2 py-fsrs 6.3.0 behaviour [V, source of the 6.3.0 wheel, `fsrs/scheduler.py` and `fsrs/card.py`; https://github.com/open-spaced-repetition/py-fsrs]

- 21 default parameters: `0.212, 1.2931, 2.3065, 8.2956, 6.4133, 0.8334, 3.0194, 0.001, 1.8722, 0.1666, 0.796, 1.4835, 0.0614, 0.2629, 1.6483, 0.6014, 1.8729, 0.5425, 0.0912, 0.0658, 0.1542` (last = decay).
- `desired_retention=0.9`, `learning_steps=(1 min, 10 min)`, `relearning_steps=(10 min,)`, `maximum_interval=36500`, `enable_fuzzing=True`.
- `_DECAY = -w[20]`, `_FACTOR = 0.9 ** (1/_DECAY) - 1`.
- Parameters are validated against bounds and raise `ValueError` when out of range.
- `review_datetime` must have `tzinfo == timezone.utc` exactly, or `ValueError`. (`ZoneInfo("UTC")` fails too.)
- State machine:
  - Learning: first review sets `S=w[rating-1]` (min 0.001) and `D=init_difficulty(rating)` clamped.
  - Learning with stability set: same-day (`days_since_last_review < 1`) uses short-term stability, otherwise normal.
  - Step logic: Again→step 0; Hard→step stays, with the 1.5×/average rule at step 0; Good→next step, or Review after the last step; Easy→Review.
  - Review + Again → Relearning step 0 with `relearning_steps[0]`.
  - Relearning mirrors Learning.
- Interval: `round(S / FACTOR * (R**(1/DECAY) - 1))`, then `max(...,1)`, then `min(..., maximum_interval)`. Whole days only.
- Fuzz applies only when `enable_fuzzing and card.state == Review` (after the state transition).
  - `interval_days = interval.days`; no fuzz if `< 2.5`.
  - Ranges `(2.5,7,0.15) (7,20,0.1) (20,inf,0.05)`.
  - `delta = 1 + Σ factor*max(min(i,end)-start, 0)`.
  - `min_ivl = max(2, int(round(i-delta)))`, `max_ivl = min(int(round(i+delta)), maximum_interval)`.
  - Result `round(random()*(max-min+1)+min)`, capped at `maximum_interval`.
- `due = review_datetime + next_interval`; `last_review = review_datetime`.
- `Card.to_dict()` gives keys `card_id, state, step, stability, difficulty, due, last_review`, with `due` and `last_review` from `datetime.isoformat()`.

### 1.3 Question 1: which crate matches?

**Neither crate implements the same scheduler.**

#### `fsrs` crate 7.0.0 (fsrs-rs) [V, https://github.com/open-spaced-repetition/fsrs-rs, `Cargo.toml`, `src/inference.rs`, `src/inference_v6.rs`, `src/model_v6.rs`; crates.io API for the version]

- The default parameter set is **FSRS-7 (34 params)**: `FSRS::default()` and `FSRS::new(&[])` use `DEFAULT_PARAMETERS` from `inference_v7`. To get py-fsrs's model you must call `FSRS::new(&FSRS6_DEFAULT_PARAMETERS)`. The constant is public, and its 21 values are identical to py-fsrs's defaults. The crate selects the model version from the parameter count.
- Scope is memory-state math only: `FSRS::next_states(Option<MemoryState>, desired_retention: f32, days_elapsed: u32) -> NextStates {again,hard,good,easy}` where each gives `MemoryState{stability,difficulty,stability_fast}` and a **fractional `f32` interval in days**.
- It has **no `Card`, no `State` enum, no learning/relearning steps, no step index, no `due`/`last_review`, no fuzz, no maximum-interval parameter, no rounding to whole days**. The Anki scheduler (learning steps, fuzz) lives in Anki's rslib, not in this crate. `fuzz.rs` is in `rslib/src/scheduler/states/` [V, https://github.com/ankitects/anki/tree/main/rslib/src/scheduler/states].
- Numeric differences from py-fsrs on identical FSRS-6 inputs [V, from `model_v6.rs` vs `scheduler.py`]:
  - `f32` instead of Python `float` (`f64`). Stability and difficulty will differ in about the 7th digit, so stored values cannot be byte-identical.
  - `S_MIN = 0.0001` (`simulation.rs`) vs py-fsrs `STABILITY_MIN = 0.001`.
  - Same-day (`delta_t == 0`) short-term stability: the crate applies `max(sinc, 1.0)` for `rating >= 2` (**Hard included**). py-fsrs applies it only for Good/Easy. **Socra grades "partial" as Hard**, so a same-day Hard review gives different stability.
  - `delta_t` is rounded (`.round()`); py-fsrs uses `timedelta.days` (floor), and the caller passes `u32` days, so flooring is the caller's job.
  - `FSRS::new` silently clips parameters (`clip_parameters`); py-fsrs raises on out-of-bounds.
  - `S_MAX = 36500` clamps stability; py-fsrs has no stability upper clamp (only the interval cap).
- Dependencies are heavy for a scheduler: `ndarray`, `rayon`, `rand`, `rand_distr`, `snafu`, `wide`, `itertools`, `bytemuck`. It is edition 2024. `rust-version` was not set in `Cargo.toml` [V]; the Rust toolchain here is 1.99.1.

#### `rs-fsrs` crate 1.2.1 [V, https://github.com/open-spaced-repetition/rs-fsrs, `Cargo.toml`, `src/parameters.rs`, `src/scheduler_basic.rs`, `src/models.rs`]

- It is **FSRS-5**: 19 weights (`0.4072, 1.1829, 3.1262, 15.4722, ...`), a fixed `DECAY = -0.5`, `FACTOR = 19/81`. It is not FSRS-6 (21 params, trainable decay). Results will differ from py-fsrs 6.x from the first review.
- The state enum includes `New = 0`; py-fsrs has only Learning/Review/Relearning, with new cards starting as Learning, step 0.
- Learning/relearning steps are **hard-coded** (Again +1 min, Hard +5 min, Good +10 min; relearn Again +5 min, ...), not configurable, not equal to py-fsrs's (1 m, 10 m) / (10 m) logic.
- The card model is different (`elapsed_days`, `scheduled_days`, `reps`, `lapses`, non-optional `stability`/`difficulty`).
- `enable_fuzz` defaults to **false**. The fuzz uses a seeded `alea` PRNG, so it is deterministic for a given `seed`. The range logic differs from py-fsrs (it lower-bounds against `elapsed_days`) and the interval is `fuzz*(max-min+1)+min`, not rounded like py-fsrs.
- The last crates.io publish was 2024-10-28 per the crates.io API [V], while the repo `Cargo.toml` says 1.2.1 (edition 2024, which was not stable then) [I: the repo head is newer than the crates.io release; I could not confirm which version contains what].

#### Conclusion

No crate reproduces py-fsrs 6.x. A port of `scheduler.py` (pure arithmetic and `match`, MIT-licensed [V, wheel METADATA]) is the only way to get the same state machine, same learning steps and the same fuzz rule. Use fsrs-rs, if at all, as an independent numeric oracle (with a tolerance of about 1e-5 relative, and excluding same-day Hard).

### 1.4 Will intervals and due dates match to the second?

- **Without fuzz: yes, for a faithful port, with these caveats.**
  - Learning/relearning intervals are exact `timedelta`s (1 min, 10 min, 90 s, 5 min 30 s); no float issue.
  - Review intervals are `round(float)` days, so a 1-ulp difference in stability only changes the result if the value sits within 1 ulp of `x.5`. That is unlikely but not impossible. Test across a large grid.
  - Python `round()` is half-to-even, so use `f64::round_ties_even` (stable). `f64::round` is half-away-from-zero and **differs** (verified: `2.5.round()` = 3 vs Python 2).
  - Python `math.e ** y` calls C `pow`, not `exp`; Rust `y.exp()` may differ by 1 ulp from `E.powf(y)`. I got equal results for one sample only [V, one value]; platform libm differences are possible [I]. Mirror the Python expression exactly with `std::f64::consts::E.powf(y)`. Avoid `mul_add` (fused multiply-add changes rounding; rs-fsrs uses it, py-fsrs does not).
  - `Scheduler` uses `f64` throughout; the port must too.
- **With fuzz: no, by design.** Production uses `Scheduler(enable_fuzzing=True)` with the process-global `random.random()`, so Python itself is not reproducible between runs.
- Pinning fuzz [V, from source]:
  - In Python: `from random import random` is imported into `fsrs.scheduler`, so either `random.seed(n)` (the bound method belongs to the global instance) or `fsrs.scheduler.random = lambda: 0.37` works. Or set `enable_fuzzing=False`.
  - In Rust: make the fuzz factor an injected `f64` in `[0,1)` (or a `trait Rng`), and feed the same constants on both sides. That is the simplest parity test.
  - Reproducing Python's seeded Mersenne Twister stream in Rust would need an MT19937 crate plus Python's `init_by_array` seeding and the 53-bit `random()` composition [I: possible, not verified; I did not check any crate]. It is not needed for the product.

### 1.5 Semantic traps (FSRS)

1. `Card.from_dict` uses `float(x) if x else None`: a stored `stability` or `difficulty` of `0.0` becomes `None` [V, card.py]. A Rust `Option<f64>` parse of `0.0` would stay `Some(0.0)`. Socra's `_check_state_fields` then rejects it for Review/Relearning. Port the truthiness rule.
2. `Card.__init__` sets `step = 0` when `state == Learning and step is None` [V]. A stored Learning card with `"step": null` is valid and becomes step 0; the Socra check runs after construction.
3. `step` must be a plain `int` (not `bool`, not `1.0`) and `>= 0` for Learning/Relearning; Review ignores `step`. serde must be fed `Value`, not a typed struct, or malformed-as-new semantics are lost (a typed deserialize failing is the same as malformed, but the exact set of accepted shapes differs, e.g. integer-valued floats, `true` as step).
4. `datetime.fromisoformat` (Python 3.11+) accepts many formats (`Z`, space separator, basic format, date-only). `chrono::DateTime::parse_from_rfc3339` is stricter [I]. Naive datetimes must be rejected ("no UTC offset") and non-UTC offsets must be accepted and converted.
5. `review_datetime.tzinfo != timezone.utc` is checked on the *review* datetime only; stored `due`/`last_review` may carry any offset and day-difference arithmetic is on instants.
6. Day arithmetic uses `timedelta.days` (floor of whole days, `(review - last_review).days`); negative (clock went backwards) gives a negative `days` → `< 1` → short-term path, and `max(0, days)` in retrievability. Use `Duration::num_days` carefully: floor for negative values differs from truncation [I: `chrono::Duration::num_days` truncates toward zero; Python floors. Verify in a test].
7. Short-term stability: `min 1.0` clamp only for Good/Easy; Hard and Again unclamped.
8. In the Learning state the day check applies only when `stability` and `difficulty` are already set; a Learning card without them is initialised from the rating.
9. `Relearning` with `Again` stays Relearning step 0; `Review + Again` with an empty relearning list stays in Review (not applicable to Socra's defaults).
10. `Scheduler.review_card` does `copy(card)`, so the input card is not mutated; keep Rust pure.
11. `due_at` for a Learning card is minutes away, so `study_queue` treats it as due soon; the queue code compares aware datetimes; use `DateTime<Utc>` throughout.

## 2. Anki `.apkg` reading

### 2.1 What the Python does [V, read from `anki_package.py` and `zstd_codec.py`]

1. `zipfile.ZipFile`; look for `collection.anki21b` (legacy `collection.anki21`/`collection.anki2` rejected with a message). Each member is read with a size cap (`read(limit+1)`).
2. zstd-decompress the first frame only with a cap; `eof` not reached means "truncated".
3. Write the SQLite bytes to a temp file and open it read-only (`file:...?mode=ro`, `uri=True`). Register collation `unicase`, set `PRAGMA trusted_schema = OFF`, and a progress handler for a 30 s deadline.
4. Tables read: `decks(id,name)`, `notetypes(id,config)`, `fields(ntid,ord,name)`, `templates(ntid,ord,config)`, and `cards JOIN notes`.
5. Hand-decoded protobuf, three places:
   - `notetypes.config` field 1 = kind (cloze = 1).
   - `templates.config` field 1 = question format, field 2 = answer format.
   - the `media` member: a zstd-compressed `MediaEntries` message, repeated field 1, each entry's field 1 = name; entry *i* ↔ zip member `str(i)`; members may themselves be zstd (magic `28 b5 2f fd`).
6. Limits and constants: 256 MiB collection, 16 MiB media map, 20 MiB per image, 50 000 cards, 30 s query deadline, etc.

### 2.2 Crates

| Need | Crate | Verified facts |
|---|---|---|
| zip | `zip` 9.10.0 [V crates.io API; `rust-version` 1.89] | Default features: `aes-crypto, bzip2, deflate64, deflate, lzma, ppmd, time, zstd, xz` [V]. You only need `deflate` (and store). Use `default-features = false, features = ["deflate"]` [I: confirm apkg members use only stored/deflate; Anki's own code in `rslib/src/import_export/package/` reads with `ZipArchive` and handles zstd itself via `zstd::stream::copy_decode`, so members are not zip-level zstd]. |
| SQLite | `rusqlite` 0.44.0 [V docs.rs features page] | `bundled` (`libsqlite3-sys/bundled`) compiles SQLite from C; `bundled-windows` does so only on Windows. Needs a C compiler (MSVC build tools on Windows) [I]. `create_collation` needs feature `collation`; `progress_handler` needs `hooks`; `deserialize_read_exact(schema, read, sz, read_only)` needs `serialize` [V, docs.rs `Connection`]. |
| zstd | `zstd` 0.14.5 (C `zstd-sys`, MSRV 1.64) or `ruzstd` 0.9.1 (pure Rust) | `zstd::bulk::Decompressor::decompress(&mut self, data, capacity)` errors when output exceeds `capacity` [V docs.rs]. The docs do not say how concatenated frames are handled [G]. For a cap, `zstd::stream::read::Decoder` + `Read::take(limit + 1)` is the safer streaming route [I]. To mirror "first frame only" use `Decoder::single_frame()` [I: believe it exists; not verified]. |
| protobuf | `prost` 0.14.6 [V crates.io API] | The Python reader needs three fields; a hand-written 30-line varint reader (a straight port) avoids `build.rs`/`protoc`. `prost` is justified only if you want typed `MediaEntries`. |

Field numbers confirmed in Anki's schema [V, https://github.com/ankitects/anki/blob/main/proto/anki/notetypes.proto and `import_export.proto`]:
- `Notetype.Config.kind = 1` (`KIND_NORMAL = 0`, `KIND_CLOZE = 1`);
- `Template.Config.q_format = 1`, `a_format = 2`;
- `MediaEntries.entries = 1`, `MediaEntry.name = 1`, `size = 2`, `sha1 = 3`, `legacy_zip_filename = 255`.

### 2.3 Existing Rust code that reads apkg

- Anki's own `rslib` has the importer (`rslib/src/import_export/package/{apkg,colpkg,media.rs,meta.rs}`) [V, https://github.com/ankitects/anki/tree/main/rslib/src/import_export/package]. It is built on `zip`, `zstd::stream::copy_decode` and `prost` `MediaEntries`.
- **It is not usable as a library**: `rslib/Cargo.toml` has `publish = false` and describes itself as "Anki's Rust library code"; it is licensed AGPL-3.0-or-later [V, file headers]; the `anki` crate name on crates.io is a 2019 placeholder (v0.0.1) [V, crates.io API]. Depending on it means a git dependency on the whole monorepo (including `anki_proto`, `i18n`, sync and networking crates) and an AGPL obligation. Importing through it also goes through Anki's full `Collection` model, not the lightweight text extraction Socra does. **Fit: none.** Use it as a reading reference only.
- I found no other maintained crate for `.apkg` reading [G: a web search was not run; treat as unverified].

### 2.4 Semantic traps (apkg)

1. **`meta` member.** Anki reads a protobuf `meta` zip member (`Meta.version`: Legacy1/Legacy2/Latest) to decide the layout; it falls back to file names only when `meta` is absent [V, `meta.rs`]. The Python code ignores `meta` and detects by file name. Keep the Python behaviour unless you want to improve it.
2. **Media map is a protobuf in the latest format but a JSON hash map in legacy packages** (`media_list_is_hashmap`) [V, `media.rs`]. Socra rejects legacy packages, so only protobuf is needed. Legacy-format maps can have gaps in the numbering; protobuf entries are positional.
3. **Zstd frames.** Python's `decompress` takes the first frame and fails on truncation. Check how the chosen Rust API treats multiple frames and truncation (above) and keep the size cap by streaming; `bulk::decompress` with a capacity allocates up front [V, docs].
4. **Collation `unicase`.** Python registers a `casefold` comparison (`_unicase`); Anki registers `unicase::UniCase` [V, `rslib/src/storage/sqlite.rs`]. The reader only needs the collation to exist so queries plan; the exact ordering does not affect results because no query sorts by name [V: queries sort by `c.id` only]. Register a trivial collation with rusqlite `collation`.
5. **`PRAGMA trusted_schema = OFF`** via `conn.pragma_update(None, "trusted_schema", "OFF")`. The deadline needs `hooks` and `progress_handler(10_000, Some(|| deadline_passed))` (return `true` to interrupt) [V signature]. The handler takes `&mut self` and needs `Send + 'static`.
6. **Open read-only.** Either `Connection::open_with_flags(path, SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_URI)` on a temp file (same as Python, including the Windows AV/indexer unlink race) or `deserialize_read_exact` in memory with `read_only = true` (feature `serialize`; I did not test it against an Anki schema-18 database [G]).
7. **Text decoding.** Python's `sqlite3` returns `str` and raises on invalid UTF-8; `rusqlite` `get::<_, String>` returns `FromSqlError::InvalidUtf8`. Both should map to "collection could not be read". `config or b""` ↔ treat `NULL` blob as empty.
8. **Different SQLite builds.** Python uses the interpreter's SQLite; `bundled` uses the version that `libsqlite3-sys` ships. `PRAGMA`/query semantics used here are basic; low risk [I].
9. **`ORDER BY c.id` plus `CASE WHEN c.odid != 0`** (filtered decks) must be copied as-is; card order affects the deck layout and `skipped` counts.
10. **Python string semantics to replicate**: `str.split` on whitespace (Unicode whitespace, `\xa0` replaced first), `str.casefold`, `len()` counts code points (limits like `MAX_FIELD_CHARS` are in chars, not bytes: use `chars().count()`), `rsplit(".",1)`, `urllib.parse.unquote` (percent-decoding with UTF-8, `errors="replace"`).
11. **`html.parser.HTMLParser`** (`_HtmlText`) is a lenient, non-spec tokenizer with `convert_charrefs=True`. Rust HTML parsers (`html5ever`, `scraper`, `tl`, `lol_html`) tokenize differently on malformed HTML, entities without a semicolon, `<script>`/`<style>` CDATA modes and unclosed tags. Card text could differ; this is the largest behavioural risk in the import. I did not research these crates [G]. Plan a golden-file corpus of real decks.
12. **Regexes**: the Python code deliberately avoids backtracking regexes. Rust's `regex` crate has no backtracking, so `_CLOZE_HEAD = \{\{c(\d{1,4})::` can be used directly [I].
13. **Resource limits.** Keep every cap. `zip` member sizes in the header can lie; always enforce the cap on the decompressed stream [I].

## 3. Stored file formats

### 3.1 Layout [V, read from `deck_store.py`, `review_file.py`]

`<decks_dir>/<16 hex>/deck.json`, `media/m<N>.<ext>`, `reviews.json`.

**`deck.json`**: `json.dumps(document, ensure_ascii=False)`, no `indent`, no `sort_keys`.
- Python's default separators are `", "` and `": "` (a space after each), so the file is *not* the compact form that `serde_json::to_string` makes.
- Key order is insertion order: `format, name, skipped, cards`; per card `id, deck, question, answer, question_images, answer_images, question_missing_images, answer_missing_images`.
- Non-ASCII is written raw (UTF-8). No trailing newline. `write_text(..., encoding="utf-8")`: on Windows, text mode with `write_text` translates `\n` to `\r\n`, but JSON string content never contains raw newlines (escaped as `\n`), and there is no newline between tokens, so this does not matter here [I].

**`reviews.json`**: `json.dump(reviews, fh, indent=2, sort_keys=True)` through an `os.fdopen(fd, "w", encoding="utf-8")` handle.
- Default `ensure_ascii=True`; keys sorted at every level, so a schedule is written `card_id, difficulty, due, last_review, stability, state, step`.
- A file-level newline translation does not apply (no raw `\n` in the middle of values; the `indent` newlines are written with `\n` by `json`, and text mode on Windows turns them into `\r\n` [I: `os.fdopen(fd, "w")` with no `newline=` argument uses the platform newline on Windows. A byte-identical Rust writer on Windows must emit `\r\n` between lines of `reviews.json`. Verify by hexdumping a file produced on Windows [G: not run]].)
- No trailing newline.

### 3.2 Verified Python vs `serde_json` differences [V, ran both; serde_json 1.x with `float_roundtrip`]

| Case | Python | serde_json |
|---|---|---|
| `{"a": 1}` default separators | `{"a": 1, "b": 2}` | `{"a":1,"b":2}`: write a `Formatter` with `begin_object_key/ begin_array_value` emitting `", "` and `begin_object_value` emitting `": "` (tested: output matched Python for a struct with nested array) |
| `indent=2` | `{}` and `[]` for empties, `",\n"` | `to_string_pretty` matched on a nested sample (empty `{}`/`[]` included); 2-space indent is the default |
| `1e-05` | `1e-05` | `0.00001` |
| `1e-06`, `1e-07`, `1.5e-07` | zero-padded two-digit exponent | `1e-6`, `1e-7`, `1.5e-7` |
| `1e16`, `1e+21`, `1.5e+300`, `5e-324` | `1e+16`, `1e+21`, `1.5e+300`, `5e-324` | same output as Python |
| `3.0`, `12345678.0`, `100.0`, `-0.0` | same | same |
| non-ASCII, `ensure_ascii=False` | raw UTF-8; control chars < 0x20 escaped (`\n \r \t \b \f` short forms, others `\u00xx`); `0x7f` raw | same (checked `é😀`; the `0x7f` check was only visible with `ensure_ascii=True`) |
| non-ASCII, `ensure_ascii=True` (default, `reviews.json`) | `\u00e9\ud83d\ude00` | **serde_json has no ASCII-escape mode**: write a `Formatter::write_string_fragment` override that emits `\uXXXX` (with surrogate pairs) [I] |

- For Socra's FSRS values (stability 0.001–36500, difficulty 1–10) the exponent forms only appear below `1e-4`, which stability never reaches (minimum 0.001) [I]. The differences matter for `deck.json` floats (none are written) and for foreign values in an unknown schedule written back. Both sides use shortest round-trip digits, so everything else printed identically in my samples [V for the listed values].
- **Parsing**: enable `serde_json` feature `float_roundtrip`; without it, parsing may be off by one ulp in rare cases [I: documented behaviour of that feature; I did not hit a failing sample]. Large integers beyond `u64`/`i64` need `arbitrary_precision` or fail, while Python keeps arbitrary ints [I].
- **Key order.** For `deck.json`, use `#[derive(Serialize)]` structs in field order (no `preserve_order` needed). For `reviews.json`, `serde_json::Value` without the `preserve_order` feature is a `BTreeMap`, which is sorted by UTF-8 bytes, which is identical to Python's code-point order [I: UTF-8 preserves code-point order]. With `preserve_order` on (e.g. pulled in by another crate through feature unification), a `Value::Object` keeps insertion order and `reviews.json` would no longer be sorted. Either sort explicitly or use `BTreeMap`.
- `reviews.json` stores other cards' schedules untouched: load into `Value`, change one key, write all back, so unknown keys and number types (`1` vs `1.0`) are preserved. A typed `Card` round trip would drop unknown keys.

### 3.3 Datetime format [V, ran Python 3.13 and `chrono 0.4`]

- py-fsrs writes `datetime.isoformat()` on an aware UTC datetime: `2026-12-20T10:11:12+00:00`; with microseconds `2026-12-20T10:11:12.005000+00:00`. **The fraction is omitted when microseconds are 0, otherwise exactly 6 digits.**
- `chrono::DateTime::<Utc>::to_rfc3339()` prints `+00:00` (same suffix) but its fraction is 3, 6 or 9 digits as needed (`...12.005+00:00`), which does **not** match Python's `.005000`. Write a custom formatter: `%Y-%m-%dT%H:%M:%S`, then `.%6f` only when `timestamp_subsec_micros() != 0`, then `+00:00`.
- Python timestamps have microsecond precision; `Utc::now()` has nanoseconds. Truncate to microseconds at the point of capture or the written value will not round-trip.
- If a stored datetime came with another offset, `isoformat()` of the parsed value would keep that offset. py-fsrs only re-serialises `due`/`last_review` of the card it just reviewed (both UTC), so only the reviewed card is affected.
- Learning-step intervals are exact in microseconds (`timedelta(minutes=1) * 1.5`, `(a+b)/2.0`), so due timestamps are reproducible to the microsecond.

### 3.4 Other file-format traps

- `deck.json` stores `format: 1`; `load` returns `None` for any other value.
- `review_file._load` drops entries whose key is not `str` or value not a `dict` and treats a non-object file as corrupt (kept aside as `reviews.json.corrupt-<UTC stamp>`; the stamp format is `%Y%m%dT%H%M%S%fZ` = 6-digit microseconds).
- `json.loads` accepts `NaN`, `Infinity`, `-Infinity`; `serde_json` rejects them. Python also tolerates duplicate keys (last wins). Whether those matter depends on whether Rust must read files written by older Python versions: they were produced by Python's own `json`, which would emit `NaN` only for NaN floats that FSRS never produces [I].
- The deck store's atomic folder swap and the RLock are filesystem and concurrency concerns, outside this research.

## 4. Gaps

- [G] I did not run py-fsrs against any Rust implementation. No numeric parity test exists yet; build one first (grid of states × ratings × elapsed times, fuzz disabled, compare stability, difficulty, state, step, `due` to the microsecond).
- [G] I did not verify that `E.powf(y)` equals Python's `math.e ** y` on all inputs, nor Rust's libm behaviour on Windows MSVC. Treat byte-identical `stability`/`difficulty` strings as a goal to measure, not a guarantee. Consider comparing parsed floats to 1 ulp and, if byte-parity matters, keeping the schedule values as the strings Python wrote when the card is not reviewed.
- [G] `Decoder::single_frame`, `deserialize_read_exact` against Anki collections, and the MT19937 seeding route were not tested.
- [G] I did not research HTML-to-text crates, nor search for third-party apkg readers.
- [G] `zip` 9.10.0 features and MSRV come from the crates.io API, not from the crate documentation page.
- [G] Windows `\r\n` handling in `reviews.json` was inferred from Python semantics, not confirmed on disk.

## 5. Sources

- py-fsrs 6.3.0 wheel (`fsrs/scheduler.py`, `fsrs/card.py`, METADATA, MIT): https://pypi.org/project/fsrs/6.3.0/ and repo https://github.com/open-spaced-repetition/py-fsrs
- fsrs-rs: https://github.com/open-spaced-repetition/fsrs-rs (files `Cargo.toml`, `README.md`, `src/inference.rs`, `src/inference_v6.rs`, `src/model.rs`, `src/model_v6.rs`, `src/simulation.rs`); https://crates.io/crates/fsrs
- rs-fsrs: https://github.com/open-spaced-repetition/rs-fsrs (files `Cargo.toml`, `src/parameters.rs`, `src/models.rs`, `src/scheduler_basic.rs`); https://crates.io/crates/rs-fsrs
- Anki: https://github.com/ankitects/anki (`rslib/Cargo.toml`, `rslib/src/import_export/package/{media.rs,meta.rs}`, `rslib/src/scheduler/states/fuzz.rs`, `rslib/src/storage/sqlite.rs`, `proto/anki/{notetypes,import_export}.proto`)
- rusqlite: https://docs.rs/rusqlite/latest/rusqlite/struct.Connection.html and https://docs.rs/crate/rusqlite/latest/features
- zstd: https://docs.rs/zstd/latest/zstd/bulk/struct.Decompressor.html
- Version and feature data: crates.io API for `zip`, `rusqlite`, `zstd`, `prost`, `ruzstd`, `anki`, `fsrs`, `rs-fsrs`
