# Audio stack: Rust replacements for Piper, faster-whisper, soundfile/numpy and huggingface-hub

Research only. Nothing was built or run; every claim comes from reading source or docs (URL given), and
**inference** marks my own reasoning. Date of research: 2026-12-20. Target: Windows 11 x64, MSVC, Rust 1.99.

## 0. What the Python server actually does (read from the repo)

### Piper (`server/src/socra_server/adapters/piper_tts.py`, `domain/speech.py`, `domain/voices.py`)

- Package: `piper-tts` **1.8.0** (`server/uv.lock`), which pulls `onnxruntime` 1.31.0. Repo `pyproject.toml` says `piper-tts>=1.8.0`.
- Voice for `SOCRA_LANGUAGE=es`: `es/es_AR/daniela/high/es_AR-daniela-high` from HF repo `rhasspy/piper-voices`, single speaker, `length_scale` 1.2 (catalogue) times the speaking speed multiplier (normal 1.0, relaxed 1.15, slow 1.3), or the `SOCRA_TTS_LENGTH_SCALE` override. Default language is `en`: `en/en_US/libritts_r/medium/en_US-libritts_r-medium`, speaker 0, length scale 1.0.
- Voice config (fetched): sample rate **22050**, `espeak.voice` = `es-419`, `phoneme_type` espeak, `noise_scale` 0.667, `length_scale` 1, `noise_w` 0.8, 1 speaker.
  https://huggingface.co/rhasspy/piper-voices/raw/main/es/es_AR/daniela/high/es_AR-daniela-high.onnx.json
- Call: `PiperVoice.load(onnx_path)` then `synthesize_wav(text, wav, syn_config=SynthesisConfig(length_scale=..., speaker_id=...))`. Only `length_scale` and `speaker_id` are overridden. All other `SynthesisConfig` fields keep their defaults, including **`normalize_audio=True`** (each sentence scaled so its peak is 1.0) and `volume=1.0`, `sentence_silence=0.0`.
- Output: 16-bit mono WAV at 22050 Hz, then `_with_lead_in` prepends **80 ms** of zero samples (`round(22050*80/1000)` = 1764 frames) using the `wave` module.
- English glossary terms inside Spanish text (`SPEECH_ENGLISH_TERMS`, true for `es`): each term is phonemized with `EspeakPhonemizer().phonemize("en-us", term)` and inlined as `[[ phonemes ]]`, which Piper reads as raw phonemes. Plain text has `[[` stripped.
- Model download: `huggingface_hub.hf_hub_download("rhasspy/piper-voices", "<model>.onnx")` and `.onnx.json`, default HF cache (`HF_HOME`/`HF_HUB_CACHE` if set in the environment; the server code sets neither).
- GPU: none for Piper (onnxruntime CPU package).

### faster-whisper (`adapters/whisper_stt.py`, `voice/dictation/transcriber.py`)

- Package: `faster-whisper` **1.2.1**, `ctranslate2` **4.8.3**, `onnxruntime` 1.31.0 (`server/uv.lock`).
- Model: `SOCRA_WHISPER_MODEL`, default **`large-v3-turbo`**, which faster-whisper maps to HF repo `mobiuslabsgmbh/faster-whisper-large-v3-turbo` (`faster_whisper/utils.py`, `_MODELS`).
  https://github.com/SYSTRAN/faster-whisper/blob/master/faster_whisper/utils.py
- Files fetched by faster-whisper: `config.json`, `preprocessor_config.json`, `model.bin` (1.62 GB), `tokenizer.json`, `vocabulary.*`; model license MIT.
  https://huggingface.co/mobiuslabsgmbh/faster-whisper-large-v3-turbo/tree/main
- Device and compute type: `SOCRA_WHISPER_DEVICE` unset gives `device=None, compute_type=None`, so `WhisperTranscriber` auto-detects. It uses CUDA/float16 only if `ctranslate2.get_cuda_device_count() > 0`, otherwise **CPU/int8**. `cuda` forces CUDA/float16; `cpu` forces CPU/int8. On any CUDA failure it rebuilds the model on CPU/int8. **So CPU int8 is the default and the only path a Rust port must match; CUDA is optional.**
- `download_root` = `voice/models/whisper` (`DEFAULT_DOWNLOAD_ROOT`). `WhisperModel(..., download_root=...)` passes it as `cache_dir` to `snapshot_download` (`transcribe.py` lines ~681-684), so the runtime layout is the HF cache layout (`models--mobiuslabsgmbh--faster-whisper-large-v3-turbo/snapshots/<rev>/`) under that folder. `setup.py::predownload_models` instead calls `download_model(model_size, output_dir=voice/models/whisper)`, which is the flat `local_dir` layout (files directly in that folder). **Observation:** the two use different layouts in the same folder, so the pre-download does not look like it warms the runtime cache. Not tested.
- Decode call (the one that matters), `WhisperModel.transcribe(audio_f32_16k, language=SPEECH_LANGUAGE, vad_filter=True, initial_prompt=<glossary prompt>, [beam_size=1 for partials])`. Everything else is the faster-whisper default:
  `beam_size=5`, `best_of=5`, `patience=1`, `temperature=[0,0.2,0.4,0.6,0.8,1.0]`, `compression_ratio_threshold=2.4`, `log_prob_threshold=-1.0`, `no_speech_threshold=0.6`, `condition_on_previous_text=True`, `prompt_reset_on_temperature=0.5`, `without_timestamps=False`, `word_timestamps=False`, `suppress_blank`, `suppress_tokens=[-1]`, VAD defaults `threshold=0.5, min_silence_duration_ms=2000, speech_pad_ms=400, min_speech_duration_ms=0` (Silero VAD **v6** ONNX shipped inside the wheel, `faster_whisper/assets/silero_vad_v6.onnx`).
  https://github.com/SYSTRAN/faster-whisper/blob/master/faster_whisper/transcribe.py , https://github.com/SYSTRAN/faster-whisper/blob/master/faster_whisper/vad.py
- Prompt: `", ".join(glossary terms)` with `Socra` moved last (faster-whisper keeps ~223 trailing prompt tokens). faster-whisper encodes it as `" " + prompt.strip()` (`transcribe.py` ~1180).
- Post-filter in the adapter: drop a segment when `no_speech_prob > 0.6 and avg_logprob < -1.0`; join with spaces; `is_valid_answer()` (silence hallucination phrases, repeated-token test); `correct_terms()`.
- `warm_up()` decodes 1 s of silence with `vad_filter=False, beam_size=1`.
- Audio in: WAV bytes from the browser. `web/src/lib/wav.ts` encodes **16 kHz, mono, 16-bit PCM** (`TARGET_SAMPLE_RATE = 16_000`, `numChannels = 1`). Python: `sf.read` (float64, scaled by 1/32768), mean over channels, **linear `np.interp` resample** if the rate is not 16000, cast to float32.

### Other

- `huggingface-hub` 2.2.0 in `uv.lock`; used only by `hf_hub_download` (Piper voices, `piper_tts.py` and `setup.py`) and inside faster-whisper.
- `soundfile` and `numpy` are used only for the WAV decode above (plus `np.zeros` in warm-up).

---

## 1. Piper TTS in Rust

### 1.1 What the Python engine does (source of truth)

I read `piper_tts/voice.py`, `phonemize_espeak.py`, `espeakbridge.c`, `phoneme_ids.py` on `main` of OHF-Voice/piper1-gpl (latest release v1.9.2, 2026-12-15). **The installed version is 1.8.0; I read `main`, so details may differ from 1.8.0** (gap).
https://github.com/OHF-Voice/piper1-gpl/tree/main/src/piper_tts

Pipeline for `synthesize_wav(text)`:

1. Split the text on `[[ ... ]]` raw-phoneme blocks (`_PHONEME_BLOCK_PATTERN`). Raw blocks go through `split_raw_phonemes`: NFD normalize, replace `ʤ ʧ ʦ ʣ ʥ ʨ`, ASCII `g`→`ɡ`, `'`→`ˈ`, one phoneme per Unicode codepoint.
2. Other parts: `espeakbridge.set_voice(espeak_voice)` then `espeak_TextToPhonemesWithTerminator` clause by clause. For each clause: strip `(lang)` switch markers by regex, append the clause terminator (`. ? ! , : ;`), add a space if the clause was not a sentence end, NFD-decompose into codepoints. A sentence ends when espeak's terminator carries the sentence flag (`CLAUSE_TYPE_SENTENCE`).
3. Per sentence: `phonemes_to_ids` = `^`(BOS) id, then for each phoneme its id followed by `_`(PAD) id, then `$`(EOS) id. Unknown phonemes are skipped with a warning.
4. Per sentence, one ONNX run with inputs `input` (int64 [1,N]), `input_lengths` (int64 [1]), `scales` (float32 `[noise_scale, length_scale, noise_w]`), and `sid` only when `num_speakers > 1`. Output float32 audio.
5. Per sentence: `normalize_audio` (divide by max abs, zeros if max < 1e-8), `volume`, clip to [-1,1]; `synthesize_wav` converts to int16 (`clip(audio*32767)` area, `audio_int16_array`) and writes sentence chunks back to back.

### 1.2 Candidates

**A. `piper-rs` 0.2.0** (MIT, 2026-05-21; GitHub thewh1teagle/piper-rs; docs.rs build failed so API docs are missing)
- https://github.com/thewh1teagle/piper-rs , https://docs.rs/piper-rs , https://raw.githubusercontent.com/thewh1teagle/piper-rs/main/Cargo.toml
- Deps: `espeak-rs` 0.2.0 (in-repo crate), `ort =2.0.0-rc.12` (**exact pin**), `ndarray` 0.16.1, `serde`, `serde_json`.
- API: `Piper::new(model, config_json)`, `create(text, is_phonemes, speaker_id, length_scale, noise_scale, noise_w) -> (Vec<f32>, sample_rate)`, `from_session`. Source: `src/lib.rs`, `src/model.rs`.
- "Pure Rust" in the README is **not accurate for the build**: `espeak-rs-sys` compiles espeak-ng from a git submodule with CMake and generates bindings with bindgen (`crates/espeak-rs-sys/Cargo.toml`, `build.rs`).

**B. Own thin crate: `ort` + `espeak-rs-sys`/`espeak-rs`** (MIT bindings around GPL espeak-ng). Port the ~300 lines of `voice.py` listed in 1.1. Nothing else is needed.

**C. `ort` alone with another phonemizer**: not viable for `phoneme_type: espeak` voices; the model was trained on espeak-ng IPA, and no other phonemizer was found that matches it (gap: I did not search exhaustively).

### 1.3 Phonemization and whether the audio will match

| Aspect | Python piper-tts | piper-rs 0.2.0 (read `lib.rs`, `model.rs`, `espeak-rs/src/lib.rs`) |
| --- | --- | --- |
| espeak-ng version | commit `724808c5…` (2026-04-06) built from source with local patches (Windows header shims, Kyrgyz table, `voices.c`) (`CMakeLists.txt`) | submodule commit `d7b26b54…` (2024-12-16, right after 1.52.0) |
| Clause API | `espeak_TextToPhonemesWithTerminator` (terminator + sentence flag) | plain `espeak_TextToPhonemes`; a sentence ends only if the phoneme string ends in `. ? !` |
| Space after a comma/colon clause | added explicitly | not added in the code I read (clauses are concatenated) |
| NFD decomposition of phonemes | yes | no (chars looked up as-is) |
| `[[ raw phonemes ]]` blocks | yes | **no**; only whole-text `is_phonemes=true` |
| Sentence handling | one ONNX run per sentence | all sentences joined by a space, **one** ONNX run |
| `normalize_audio` | on (peak-normalise per sentence) | **absent**; raw float32 from the model |
| Phoneme id lookup | list of ids per phoneme (`phonemes_to_ids`) | first id only (`map.get(&ch).first()`) |
| `(lang)` markers | stripped | stripped |

Consequences:
- **Facts**: espeak-ng versions differ between the two; piper-rs omits raw-phoneme blocks, NFD, per-sentence runs and normalisation. The glossary feature (`[[ ]]` English terms in Spanish text) cannot work with `piper-rs` as published.
- **Inference**: because of the missing comma-space and the single run, piper-rs would produce a different phoneme-id sequence from Python on text with commas, so audio would differ audibly in pauses. I did not run it.
- **Inference**: even Python's own audio is probably not byte-reproducible between runs. The `scales` input has `noise_scale` 0.667 and `noise_w` 0.8, which exist to add sampling noise to the VITS generator. I did not verify that the exported ONNX graph samples random noise. If it does, tests must compare **phoneme-id sequences** (deterministic) and duration/peak/sample-rate of the WAV, not WAV bytes.
- The model, the ids and the three scales are identical in every option because they come from the same `.onnx` and `.onnx.json`. With the same phonemes the audio should be statistically equivalent, not byte-equal. For identical phonemes you need the **same espeak-ng revision and data**; no published crate pins `724808c5`. Ship `espeak-ng-data` from the same build and diff phoneme strings against Python on a corpus of the real exam prompts (es-419 and en-us).

**Recommendation: option B**, starting from the `piper-rs`/`espeak-rs-sys` code as a reference or a vendored fork (MIT). `espeak_TextToPhonemesWithTerminator` exists in espeak-ng's `speak_lib.h` on master, so a custom FFI call is possible; `espeak-rs-sys` bindings come from `wrapper.h` via bindgen, so check that the symbol is exported in the pinned submodule (the 2024-12 commit has it in `speak_lib.h`).
https://github.com/espeak-ng/espeak-ng/blob/master/src/include/espeak-ng/speak_lib.h

### 1.4 Licensing

- espeak-ng: GPL-3.0 (GitHub license API reports `GPL-3.0`; `COPYING` is GPLv3). https://github.com/espeak-ng/espeak-ng
- `espeak-rs`, `espeak-rs-sys`, `piper-rs`: declared MIT, but they compile and link espeak-ng. **Inference (not legal advice):** a Rust binary that statically links espeak-ng is a GPL-3 combined work and the whole distributed binary would have to be offered under GPL-3. The Python `piper-tts` package is already GPL-3.0-or-later (https://github.com/OHF-Voice/piper1-gpl/blob/main/docs/LICENSING.md says the engine is GPL-3.0-or-later) and `THIRD_PARTY_NOTICES.md` says "installed as a dependency, not bundled". A single Rust executable removes that distinction. Options: ship the whole project as GPL-3, or load `espeak-ng.dll` only at runtime / in a separate process and ship it as a separate GPL component (still needs GPL compliance for that component; I did not research the "mere aggregation" boundary).
- Voice: `es_AR-daniela-high` MODEL_CARD: dataset OpenSLR 61, CC BY-SA 4.0, **fine-tuned from the US English lessac voice** (Blizzard 2013 licence restricts commercial use). https://huggingface.co/rhasspy/piper-voices/raw/main/es/es_AR/daniela/high/MODEL_CARD . Piper's licensing page says Piper takes no position and that a copy downloaded before the late-2026 retrain may be the lessac-derived one. https://github.com/OHF-Voice/piper1-gpl/blob/main/docs/LICENSING.md . Unchanged by the port, but note it before commercial distribution.

### 1.5 Windows build steps (from the sources)

- `piper-rs`: needs CMake and a C/C++ toolchain for espeak-ng; `bindgen` 0.69 needs libclang (**inference from the build-dependency**: LLVM must be installed and `LIBCLANG_PATH` set). `build.rs` copies `espeak-ng-data` into the target dir with `robocopy`. At runtime espeak-rs looks for the `espeak-ng-data` folder via `PIPER_ESPEAKNG_DATA_DIRECTORY`, then the current dir, then the exe dir. Clone with `git submodule update --init` (the example comment says so).
  https://github.com/thewh1teagle/piper-rs/blob/main/BUILDING.md : "Link failed on Windows... make sure your Visual Studio is >= 17.11" (ONNX Runtime link error `__std_mismatch_1`).
- `ort` (rc.15, 2026-10-19, ONNX Runtime 1.31.0): `download-binaries` and `copy-dylibs` are default features and a TLS feature is required; `load-dynamic` + `ORT_DYLIB_PATH` is "recommended"; static linking is preferred when a static build exists. https://github.com/pykeio/ort/blob/main/docs/content/setup/cargo-features.mdx , https://github.com/pykeio/ort/blob/main/docs/content/setup/linking.mdx . (Gap: whether the prebuilt Windows x64 MSVC binary is static or a DLL was not verified.)
- **Version trap:** `piper-rs` pins `ort =2.0.0-rc.12`; current is rc.15. If the app also uses `ort` directly (Silero VAD, section 2.5), Cargo cannot unify the two, so use a vendored/forked piper crate or option B.
- ONNX Runtime versions: Python uses 1.31.0; `ort` rc.15 targets 1.31.0, rc.12 an older one (gap: exact rc.12 version not checked). Same model, so no behavioural issue expected.

### 1.6 Semantic traps (Piper)

1. espeak-ng revision drift changes phonemes and therefore audio.
2. No sentence split and no per-sentence normalisation in `piper-rs`: loudness and pauses differ (normalisation also affects the 80 ms lead-in feel; the lead-in is applied after and is just zeros).
3. `[[ ]]` raw blocks and `en-us` glossary phonemes must be reimplemented (incl. `RAW_PHONEME_REPLACEMENTS`). Phonemes not in the voice's `phoneme_id_map` (es_AR has a Spanish inventory) are silently skipped, so English IPA symbols vanish; Python behaves the same (warning), so keep that.
4. `phoneme_id_map` values are lists; piper-rs takes only the first element.
5. Python converts to int16 with its own rounding/clipping; port exactly (`audio_int16_array` in `voice.py`) and write with `hound`.
6. `espeak_SetVoiceByName` is process-global; Python guards it with a lock (`ESPEAK_LOCK`). Use a mutex in Rust.
7. Normal catalogue voice `length_scale` is multiplied by the speed in Python (`round(x, 6)`); keep the rounding.
8. Model load: `piper-rs` builds a default `Session` (no thread/optimisation settings). Python's `PiperVoice.load` options (`use_cuda` false) are not matched. Performance only.

---

## 2. faster-whisper in Rust

### 2.1 Candidates

| | whisper-rs 0.16.0 | ct2rs 0.12.0 | candle (candle-transformers whisper) |
| --- | --- | --- | --- |
| Engine | whisper.cpp (ggml), via FFI | CTranslate2 (same engine as faster-whisper), via FFI (cxx) | pure Rust tensor library |
| License | Unlicense (whisper.cpp MIT) | MIT | Apache-2.0/MIT (not re-checked) |
| Model files | ggml `.bin` (not the CT2 files) | **the exact CT2 dir faster-whisper uses** | safetensors from `openai/whisper-*` |
| Last release | 0.16.0 on crates.io 2026-03-12; GitHub repo archived, moved to Codeberg | 0.12.0, 2026-12-10 | candle-core 0.11.1, 2026-10-31 |

Sources: https://docs.rs/whisper-rs , https://codeberg.org/tazz4843/whisper-rs , https://github.com/tazz4843/whisper-rs (README "MIGRATED", archived), https://github.com/jkawamoto/ctranslate2-rs , https://github.com/huggingface/candle/tree/main/candle-examples/examples/whisper

### 2.2 Can it load the model the server uses?

- **ct2rs: yes.** `Whisper::new(model_dir, Config)` takes a CTranslate2 directory containing `model.bin`, `tokenizer.json`, `preprocessor_config.json` (its example converts with `--copy_files preprocessor_config.json tokenizer.json`). `mobiuslabsgmbh/faster-whisper-large-v3-turbo` contains exactly those (plus `config.json`, `vocabulary.json`). So the existing download is reusable as is. Requires the `whisper` feature. https://github.com/jkawamoto/ctranslate2-rs/blob/main/ct2rs/examples/whisper.rs
- **whisper-rs: no.** whisper.cpp loads ggml files; the README of whisper.cpp does not describe conversion from CTranslate2. Pre-converted `ggml-large-v3-turbo.bin` (1.62 GB), `-q8_0` (874 MB), `-q5_0` (574 MB) exist at https://huggingface.co/ggerganov/whisper.cpp/tree/main (model table in https://github.com/ggml-org/whisper.cpp/blob/master/models/README.md). Same OpenAI weights (**inference**: the turbo model is the same network), a different file and different numerics (ggml f16 vs CT2 int8).
- **candle: no for CT2.** `WhichModel::LargeV3Turbo` loads `openai/whisper-large-v3-turbo` safetensors; quantized GGUF only for tiny/tiny-en in the example (`unimplemented!` otherwise). https://github.com/huggingface/candle/blob/main/candle-examples/examples/whisper/main.rs

### 2.3 Options the adapter needs

| Option | faster-whisper (used) | ct2rs | whisper-rs / whisper.cpp | candle example |
| --- | --- | --- | --- | --- |
| `language="es"` | yes | yes (`language: Option<&str>`) | `set_language` | `--language` |
| beam size (5; 1 for partial) | `beam_size` | `WhisperOptions.beam_size` (default 5; 1 = greedy) | `SamplingStrategy::BeamSearch{beam_size, patience}` (patience has no effect in whisper.cpp), `Greedy{best_of}` | not found in the example (greedy with temperature fallback) |
| `initial_prompt` | yes | **not in the high-level `Whisper` API**: `generate_prompt` builds only `<|startoftranscript|><|lang|><|transcribe|>[<|notimestamps|>]`. `ct2rs-sys`'s `generate(features, prompts, options)` takes arbitrary prompt tokens, so you would build the `<|startofprev|>…` prompt yourself (inference) | `FullParams::set_initial_prompt`; whisper.cpp also has `carry_initial_prompt` (repeat it every window) | none found |
| VAD filter | Silero v6 inside faster-whisper | **none**; port it yourself | built in: `enable_vad`, `set_vad_model_path`, `set_vad_params`; needs a separate Silero model file (whisper.cpp README: `download-vad-model.sh silero-v6.2.0`) | none |
| temperature fallback (0..1 step 0.2) | yes | `WhisperOptions.sampling_temperature` is a single value; no fallback loop | `set_temperature`, `set_temperature_inc` (default inc 0.2), `entropy_thold` 2.4, `logprob_thold` -1.0 | fallback loop in the example (`temperature` tries) |
| no-speech filter | `no_speech_threshold` 0.6 | `return_no_speech_prob` option exists in `WhisperOptions`; high-level `Segment` does not carry it (inference from `generate_segments`) | `set_no_speech_thold` | not checked |
| `avg_logprob` per segment (adapter filter) | yes | `return_scores` exists; mapping to `avg_logprob` unverified | segment/token probabilities available (API not checked in detail) | not checked |
| word timestamps (not used) | yes | yes, DTW via `generate_segments` | `set_token_timestamps` (experimental) | no |
| timestamp-token decoding (`without_timestamps=False`) | yes | `generate(.., timestamp=false)` adds `<|notimestamps|>` (different decoding mode); `generate_segments` uses timestamps but treats each 30 s chunk as one segment | yes | `--timestamps` |
| >30 s audio | sliding window with timestamp-based seek, `condition_on_previous_text=True` | split into independent 30 s chunks (`samples.chunks(n_samples)`), no seek, no previous-text conditioning | sequential windows | sequential windows |
| compute type | `int8` (CPU) | `Config.compute_type` (set it to int8) | ggml quantisations (`q5_0`, `q8_0`) | f32/f16 |

Sources: ct2rs `ct2rs/src/whisper.rs`, `ct2rs-sys/src/sys/whisper.rs` (WhisperOptions defaults: beam 5, patience 1, max_length 448, `max_initial_timestamp_index` 50); whisper.cpp `include/whisper.h`, `src/whisper.cpp` (default params); https://docs.rs/whisper-rs/latest/whisper_rs/struct.FullParams.html ; https://docs.rs/whisper-rs/latest/whisper_rs/enum.SamplingStrategy.html ; faster-whisper `transcribe.py`.

Defaults that differ if you rely on library defaults (whisper.cpp, `whisper_full_default_params`, `whisper_vad_default_params`):
- `no_context = true` (faster-whisper: `condition_on_previous_text=True`).
- VAD: `min_speech_duration_ms 250`, `min_silence_duration_ms 100`, `speech_pad_ms 30`, `threshold 0.5` (faster-whisper: 0, **2000**, **400**, 0.5).
- Greedy `best_of` 5; beam search default beam 5 per the whisper-rs docs.

### 2.4 Will transcriptions match faster-whisper's text?

Plainly: **No Rust option can be promised to give identical text. Expect near-identical text on clean short utterances with ct2rs, and noticeable differences with whisper-rs or candle.** Nothing here was run; this is from reading the code.

- **ct2rs** runs the same CTranslate2 decoder on the same `model.bin`, so the neural part is the same *if* the compute type, features and prompt match. What differs (source read):
  1. Mel features come from ct2rs's own `Spectrogram`/`log_mel_spectrogram` (Rust), not faster-whisper's numpy STFT; tiny float differences are possible. In `generate_mel_spectrogram` the unused part of the last 30 s chunk is left as **zeros** in the normalised mel array, while Whisper/faster-whisper pad the audio with silence and compute features on it. **Inference:** zero-filled mel columns are not the same as the normalised log-mel of silence, which may change output on short clips (the app's typical case). Worth a direct test; if it matters, compute the mel with your own padding and call `ct2rs-sys`.
  2. No initial prompt in the high-level API, so the glossary priming is lost unless you drop to `ct2rs-sys` (the prompt would need the `<|startofprev|>` token layout that faster-whisper builds; read `transcribe.py::get_prompt`).
  3. No VAD, no temperature fallback, no `condition_on_previous_text`, no `no_speech`/`avg_logprob` filter unless rebuilt.
  4. Default ct2rs backend is `ruy` (`default = [..., "ct2rs-sys/ruy", ...]`), while Python's ctranslate2 wheel is built with MKL/oneDNN on x86 (inference from README; the wheel build was not inspected). Numerics and speed can differ; `mkl`, `dnnl` features exist.
- **whisper-rs** gives every option the app uses (initial prompt, beam, VAD, temperature fallback, no-speech threshold) but through whisper.cpp's own implementation: different weights file (ggml), different tokenizer/mel code, different defaults (above), different VAD model version and parameters. Text will differ on a share of inputs (punctuation, casing, glossary terms, hallucination behaviour). It can be tuned (set VAD params to 2000/400/0, `no_context=false`) but not made identical.
- **candle**: no VAD, no initial prompt, different runtime; text would differ.

The adapter's *post*-processing (`is_valid_answer`, `correct_terms`, the hallucination list) is plain Rust-portable string logic and will behave the same on whatever text arrives, which limits the damage from small text differences.

### 2.5 VAD

faster-whisper's VAD is `silero_vad_v6.onnx` (bundled in the faster-whisper wheel; copy it from `site-packages/faster_whisper/assets/`) plus `get_speech_timestamps` in `vad.py` (pure numpy, ~300 lines) that turns frame probabilities into chunks, and `collect_chunks`/timestamp restoration. Porting = ONNX session via `ort` + translating that file. The crate `voice_activity_detector` 0.2.1 (2025-08-04) wraps Silero **V5** with fixed 512-sample windows at 16 kHz, so it does not match v6 (https://github.com/nkeenan38/voice_activity_detector). Gap: I did not check whether v5 and v6 have the same input signature.

### 2.6 Recommendation

- If fidelity with today's behaviour matters most: **`ct2rs`** (+ `ort` for Silero VAD, own prompt/fallback logic via `ct2rs-sys`). Fit: **partial** (engine and model files match; five features have to be written).
- If time to a working port matters most: **`whisper-rs`** with the ggml turbo model (q8_0 874 MB or f16 1.62 GB). Fit: **partial** (all options available, output will differ). Maintenance note: the GitHub repo is archived and the project moved to Codeberg; crates.io 0.16.0 is from 2026-03-12.
- `candle`: fit **none** for this app today.

### 2.7 Build and Windows notes

- ct2rs: CMake and a C++ compiler required; builds CTranslate2 from a **fork** submodule (`jkawamoto/CTranslate2`, `.gitmodules`) rather than the PyPI wheel's source; README: on Windows `RUSTFLAGS=-C target-feature=+crt-static` "might be required"; backend features `mkl`, `dnnl`, `ruy`, `openblas`, `cuda`...; `ct2rs-platform` crate selects `openmp-runtime-intel, dnnl, cuda, cudnn, cuda-dynamic-loading, mkl` on Windows (CUDA-enabled, so for a CPU-only app pick features explicitly). `whisper` feature needed. https://github.com/jkawamoto/ctranslate2-rs/blob/main/README.md , https://github.com/jkawamoto/ctranslate2-rs/blob/main/ct2rs-platform/Cargo.toml
- whisper-rs: whisper.cpp builds with CMake and MSVC (whisper.cpp README); whisper-rs README points to `BUILDING.md` for Windows. CPU speed options in whisper.cpp: AVX, OpenBLAS (`-DGGML_BLAS=1`), OpenVINO. Features `cuda`, `vulkan`, `openblas`, none default. https://github.com/ggml-org/whisper.cpp , https://codeberg.org/tazz4843/whisper-rs
- Both are C++ FFI, not pure Rust.

### 2.8 Semantic traps (Whisper)

1. Silero VAD defaults differ between faster-whisper and whisper.cpp (2000/400/0 vs 100/30/250 ms). faster-whisper's `min_silence_duration_ms=2000` means pauses under 2 s do not split speech.
2. `no_context`/`condition_on_previous_text` defaults are opposite.
3. ct2rs 30 s chunks are independent, and `generate` with `timestamp=false` is a different decoding mode from faster-whisper's `without_timestamps=False`.
4. Initial prompt: faster-whisper puts it first in the running context and keeps it until a temperature reset (`prompt_reset_on_temperature=0.5`); whisper.cpp prepends it to the first window and, with `carry_initial_prompt`, to every window. For utterances under 30 s (the common case here) this barely matters.
5. The prompt token budget (~223 tokens kept by faster-whisper) must be applied by the caller in the other libraries.
6. Warm-up (`vad_filter=False`, silence) must stay off the VAD path, same as today.
7. `float32` audio input range must be [-1, 1] (ct2rs docs; whisper.cpp wants f32 16 kHz mono).
8. Do not run two decodes at once on one model without a lock; the Python adapter serialises with an `RLock` and shares one model.

---

## 3. soundfile / numpy → `hound`, `symphonia`, `Vec<f32>`, `rubato`

What the app needs: decode PCM16 WAV bytes (browser output) to mono 16 kHz f32; encode mono PCM16 WAV at 22050 Hz; prepend 80 ms of zeros. Python measures duration with `wave`.

- **`hound` 3.5.1** (last release 2023-09-25): WAV only, reads/writes from `Read`/`Write` (so in-memory `Cursor<Vec<u8>>` works). Enough for both directions. https://crates.io/crates/hound . It is also the crate ct2rs's own example uses. Stable but not recently updated (gap: no open-issue review).
- **`symphonia` 0.6.1** (2026-08-13, MPL-2.0): pure-Rust decode of WAV, FLAC, MP3, OGG, MP4... "Excellent" for WAV/PCM. Needed only if the page ever sends non-WAV (it sends WAV today). https://github.com/pdeljanov/Symphonia
- **Plain `Vec<f32>`** for samples: `i16 as f32 / 32768.0` equals soundfile's float64 conversion followed by `astype(float32)` bit for bit, because `k/32768` is exactly representable in f32 for 16-bit `k` (**inference**, trivial to unit-test).
- Channel downmix: `mean` over channels as Python does (`data.mean(axis=1)`); average in f32 or f64, differences are below float precision of the model input.
- Resampling: Python uses **linear interpolation without anti-aliasing** (`np.interp` on `np.linspace(0, len, int(duration*16000), endpoint=False)`), and only when the input rate is not 16 kHz (never, for the current page). To match exactly, write the same 10-line interpolation. `rubato` 5.1.1 (2026-12-10; sinc/FFT resamplers with anti-aliasing, new `audioadapter` buffer API in v5) is a *better* resampler but not equivalent. https://github.com/HEnquist/rubato . Use it only if you accept different samples for non-16 kHz input.
- Traps: `target_len = int(duration*16000)` truncates (floor), `sf.read` of 24/32-bit WAV and float WAV would need `hound` sample-format branches; `np.interp` clamps at the ends; empty audio returns `""` before decode; `hound::WavWriter` requires the spec up front (the lead-in is just `1764` zero samples written before the audio); do not forget the int16 clipping in section 1.6 (5).

## 4. huggingface-hub → `hf-hub`

- Published crate: **`hf-hub` 1.0.0** (crates.io `max_stable_version`; I unpacked `hf-hub-1.0.0.crate`). Apache-2.0, async `HFClient` (reqwest + tokio, rustls default) and `HFClientSync` behind the `blocking` feature. It is a rewrite of the old 0.x API (`Api`, `ApiBuilder`, `Repo`): code examples for 0.4 do not apply. https://crates.io/crates/hf-hub , https://github.com/huggingface/hf-hub
- **Cache layout is the Python one** (`<cache>/models--org--name/{blobs/<etag>, snapshots/<commit>/<file>, refs/<rev>}`; plus Python's shared Xet blob store is understood by scan/delete). Source: `hf-hub/src/cache/mod.rs`, `cache/storage.rs` (`repo_folder_name`, `snapshot_path`, `ref_path`, `blob_path`) on main. On Windows, when symlinks are not allowed, pointer files are copies (`create_pointer_without_symlink`); Python's `huggingface_hub` does a similar fallback, so both can read each other's snapshots (**inference**; I did not run a cross-read).
- **Cache directory resolution in the published 1.0.0**: `HFClientBuilder::cache_dir` → `HF_HUB_CACHE` → `$HF_HOME/hub` → `~/.cache/huggingface/hub` (`hf-hub-1.0.0/src/client.rs` lines ~201 and ~356, README env table). **Trap:** on GitHub `main` (version 1.1.0, unpublished at the time of reading) the default is `.cache/huggingface/hub` **relative to the current directory** and the env variables are not read. Pin the crate version (`=1.0.0`) or set `cache_dir` explicitly; do not depend on git main.
- Reuse of already downloaded models: yes in principle.
  - Piper voices: existing cache at `~/.cache/huggingface/hub/models--rhasspy--piper-voices` (seen on this machine) has **several snapshot folders** (4 seen). The right one is the commit that `refs/main` points to, and `hf-hub` resolves that through `refs/main`/network. With `local_files_only` it returns an existing snapshot path; with a commit hash it returns the snapshot directly when present (`download.rs`). A revision change upstream (the late-2026 retrain mentioned in Piper's licensing docs) makes the Rust client download a new snapshot if it checks the network.
  - faster-whisper model: **layout depends on how it was fetched.** At runtime Python uses `cache_dir=voice/models/whisper` (HF cache layout); `setup.py` uses `output_dir=voice/models/whisper` (flat files + `.cache/huggingface` metadata). The Rust app must look for `model.bin` in both: `voice/models/whisper/model.bin` and `voice/models/whisper/models--mobiuslabsgmbh--faster-whisper-large-v3-turbo/snapshots/*/model.bin` (or point `hf-hub` `cache_dir` at `voice/models/whisper`). Not verified on disk here (the folder was empty on this machine).
  - `voice/setup.ps1` sets `HF_HOME=voice/.cache/huggingface` for the Kokoro experiment; the server itself sets neither `HF_HOME` nor `HF_HUB_CACHE` (grep), so it uses `~/.cache/huggingface`.
- Used calls: `HFRepository::download_file` (single file, `local_files_only`, `force_download`, `local_dir`) and `snapshot_download` with `allow_patterns` (exists in `repository/download.rs`) is the equivalent of the `allow_patterns` list in faster-whisper's `download_model`. `scan_cache` can enumerate the cache.
- Weight: pulls `reqwest`, `hyper`, `tokio`, `hf-xet`, `sha2`. Alternative for just two or three files: plain HTTPS GET to `https://huggingface.co/<repo>/resolve/main/<file>` with `reqwest`, writing to the same cache layout yourself (not recommended: you would reimplement etag/refs/locking).

## 5. Size, startup and load time

Only what a source states; no benchmarks were run.

- Model sizes: `model.bin` of faster-whisper large-v3-turbo 1.62 GB; whisper.cpp ggml turbo f16 1.62 GB, q8_0 874 MB, q5_0 574 MB (HF listings above); whisper.cpp models table says large-v3-turbo 1.5 GiB and q5_0 547 MiB.
- Memory: faster-whisper README (small model, CPU int8, 8 threads, i7-12700K, 13 min audio): 1m42s and 1477 MB; no turbo or large-v3 CPU figure published there. whisper.cpp README memory table (large 2.9 GiB disk, ~3.9 GB RAM) has no turbo row. So no source gives turbo CPU load time, RAM or latency (**gap**).
- Piper: no source consulted gives the size or load time of `es_AR-daniela-high.onnx` or ONNX Runtime session creation time (**gap**). Piper's own run is one ONNX run per sentence in both implementations.
- Binary size: no source found for `ort`, `ct2rs` or `whisper-rs` binaries (**gap**). Structural facts only: `ort` copies `onnxruntime.dll` next to the exe by default (`copy-dylibs`), so the shipped footprint is exe + DLL(s) + `espeak-ng-data` folder + model files. `ct2rs` with `crt-static` links CTranslate2 and its CPU backend (MKL/oneDNN make it larger) into the exe or DLLs.
- Startup: Python loads models in a background thread then warm-up (`warm_up`). A Rust port keeps the same shape; the model load time is dominated by reading a 1.6 GB file in either language (**inference**).

## 6. Summary table

| Dependency | Recommended | Fit | Output vs current engine |
| --- | --- | --- | --- |
| piper-tts | own port on `ort` + `espeak-rs-sys` (reference: `piper-rs` 0.2.0, MIT) | partial (piper-rs as is: no `[[ ]]`, no per-sentence run, no normalisation) | same model and scales; matches only if espeak-ng revision and phoneme ids match; audio is not byte-reproducible even in Python (inference) |
| faster-whisper | `ct2rs` 0.12.0 (+ `ort` Silero VAD v6 port); alternative `whisper-rs` 0.16.0 | partial | ct2rs: same engine/weights, close but not guaranteed equal; whisper-rs: different weights file and defaults, will differ |
| soundfile / numpy | `hound` 3.5.1 + `Vec<f32>` (+ hand-written linear resample; `symphonia` only if non-WAV) | good | bit-equal for 16-bit WAV (inference) |
| huggingface-hub | `hf-hub` `=1.0.0` | good | cache layout compatible; pin version and set cache dir |

## 7. Top risks

1. **espeak-ng GPL-3 in one static binary** and a different espeak-ng revision than Python's: licence decision for distribution, and phoneme drift (a golden-phoneme test against Python is needed).
2. **ct2rs missing features**: initial prompt, VAD, temperature fallback, no-speech filter, and zero-padded mel for short clips; the glossary prompt is central to the product. Plan to use `ct2rs-sys` directly.
3. **Build/dependency friction on Windows**: CMake + C++ (CTranslate2 fork, espeak-ng), libclang for bindgen, `ort` pin conflict (`piper-rs` pins rc.12; current rc.15), `hf-hub` git main vs 1.0.0 cache default.

## 8. Gaps (not verified)

- Installed `piper-tts` 1.8.0 source; I read `main` (v1.9.2).
- No code was compiled or run: build steps, phoneme equality, audio equality, VAD v5/v6 interface, ct2rs short-clip effect, and all performance numbers are unmeasured.
- Whether the exported Piper ONNX graph is stochastic; whether `ort` rc.15's Windows prebuilt is static or DLL; exact `ort` rc.12 ONNX Runtime version.
- espeak-ng behaviour difference between commit `724808c` and `d7b26b5` for es-419 (not diffed).
- How `ct2rs` exposes `avg_logprob`/`no_speech_prob` per segment (only the sys-layer fields were seen).
- Legal conclusion on GPL linkage is my inference, not advice.

## Key sources

- https://github.com/OHF-Voice/piper1-gpl (`src/piper_tts/voice.py`, `phonemize_espeak.py`, `espeakbridge.c`, `docs/LICENSING.md`, `CMakeLists.txt`)
- https://github.com/thewh1teagle/piper-rs , https://docs.rs/piper-rs
- https://github.com/espeak-ng/espeak-ng
- https://github.com/pykeio/ort (docs/content/setup/*)
- https://github.com/SYSTRAN/faster-whisper (`faster_whisper/transcribe.py`, `vad.py`, `utils.py`, README benchmarks)
- https://github.com/jkawamoto/ctranslate2-rs (`ct2rs/src/whisper.rs`, `ct2rs-sys/src/sys/whisper.rs`, `README.md`, `ct2rs-platform/Cargo.toml`)
- https://docs.rs/whisper-rs , https://codeberg.org/tazz4843/whisper-rs , https://github.com/ggml-org/whisper.cpp (`include/whisper.h`, `src/whisper.cpp`, README)
- https://github.com/huggingface/candle/tree/main/candle-examples/examples/whisper
- https://huggingface.co/rhasspy/piper-voices , https://huggingface.co/mobiuslabsgmbh/faster-whisper-large-v3-turbo , https://huggingface.co/ggerganov/whisper.cpp
- https://github.com/huggingface/hf-hub , crates.io `hf-hub-1.0.0.crate`
- https://crates.io/crates/hound , https://github.com/pdeljanov/Symphonia , https://github.com/HEnquist/rubato
