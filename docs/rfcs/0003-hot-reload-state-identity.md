# RFC 0003: State-preserving hot reload

- **Status**: Implemented
- **Author(s)**: Weft contributors
- **Created**: 2026-12-01
- **Target Milestone**: M2b

## 1. Problem

An edit to an imported button style should appear in the running counter without losing its current count. Editors can temporarily remove files or save incomplete syntax. Input delivered during those edits must continue to operate on the last displayed component and must execute each click once.

## 2. Proposed Semantics

`weft dev <file.wf>` initially performs the same bounded module analysis, component selection and window startup as `weft run`. The first entry component is the runnable component. A missing or invalid initial program, failed initial frame, or fatal GPU error exits unsuccessfully. After startup, reload errors go to stderr and the window stays interactive.

**Inputs.** The dev host watches the entry spelling supplied on the command line, the root-relative import paths actually resolved, and the canonical sources actually read, including failed lookups. Each new analysis replaces the watch set, including after diagnostics. Atomic-save replacements, deletion/recreation, newly referenced missing files, transitive imports and changes to a symlink's target are observable. Module discovery, root containment, UTF-8 validation and source budgets come from RFC 0002. The host compares the bounded contents read by the compiler and observed I/O outcomes. Modification timestamps and file lengths alone cannot identify a revision.

A single background worker polls for changes and compiles changed inputs. It waits at least 40 ms between checks. Larger graphs extend the wait to one millisecond per 16 KiB of observed bytes or per four observed paths, whichever is longer. This bounds repeated idle reads while keeping small projects responsive. Unchanged polls reuse the previous analysis. A single pending result holds the latest observed revision and wakes the window thread. Immediately before handing a prepared candidate to the renderer, the UI thread checks the mailbox again. A result published by this handoff supersedes the older candidate, including a result that reports errors. A save arriving after the handoff is handled on a subsequent redraw. Window shutdown stops the worker. A warm edit-to-redraw time below 100 ms on the two-file desktop counter is a performance target. Poll interval, compiler work, font shaping, GPU availability and compositor scheduling all contribute to latency.

**State identity.** A preserved slot is identified by the canonical entry path, component name, field name, `state` kind and resolved scalar type. Explicit and inferred annotations that resolve to the same type match. Field order, source offsets and initializer text do not affect identity. Surviving states keep their live values. A new or renamed field, a type/kind change or a different first component initializes from the new program. Deletions discard values. Reintroducing a deleted field after a committed reload starts it afresh.

Construction installs compatible values in declaration order before evaluating initializers that read them. Props initialize from the candidate source. Derived fields rebuild from their new formulas and the migrated values. Every candidate owns fresh runtime handles, dependency edges and retained-string accounting. Aliased strings in surviving states share a single charge in the new budget. A successful swap drops the old graph and all of its subscriptions and callbacks.

**Frame boundary.** The UI thread migrates the most recent committed state, evaluates a candidate frame and submits it using the existing window and renderer. Only a successful frame submission installs the candidate component, hit map and DPI together. An occluded, skipped, or retryable submission leaves the candidate pending. A subsequent attempt migrates again, including any intervening clicks. A compile, initialization, or frame-evaluation error discards the candidate and keeps the active component. The candidate's first submitted frame paints hover using the current physical pointer, the candidate DPI and the topmost button in the new layout. Committing it cancels a press begun on the previous generation. Screen coordinates, current window size and renderer survive a reload.

## 3. Alternatives Considered

Matching field positions would transfer data across unrelated declarations after a reorder. Reusing live signal IDs would expose obsolete subscriptions and partially updated input handlers. Fresh generation construction costs an extra component during preparation and gives rollback a single commit point. A polling worker uses the existing filesystem resolver and supports editor atomic saves on all three desktop platforms with the locked dependency set. Native filesystem notifications remain a possible future optimization.

## 4. Compatibility & Migration Impact

Existing `.wf` syntax, IR, runtime scheduling and `run` semantics continue to work. Watching is enabled by `dev`. The host uses the current Rust 1.89 workspace dependencies. A developer who intentionally renames a state gets its new initializer on the next successful frame.

## 5. Acceptance Tests

- Replay the real counter with a test presenter. Click to 1, edit an imported style and inspect its paint command, break the style, click to 2, repair it and click once to 3. Check the drawn label and derived value.
- Exercise inferred/annotated identity, reordered fields, renamed/deleted/reintroduced fields, type and kind changes, a renamed component, dependent initializers, changed props and derived formulas, string aliases and cleanup of old subscriptions.
- Simulate an unsubmitted candidate and interleaved clicks, cancel a press spanning commit, and reject runtime initialization and frame-evaluation errors. Verify the previous action and frame remain usable.
- During candidate text measurement, publish a newer valid or invalid revision and verify the superseded component never reaches the presenter. Check the first submitted hover color with unchanged and moved buttons, a DPI change and a skipped submission.
- Exercise the real filesystem with transitive dependencies, same-length edits, atomic saves, missing imports, deletion/recreation, graph changes and bounded reads. Repeated unchanged polls produce no new result.
- Run the workspace validation matrix and exercise the counter in a native GPU window with live style edits and recovery from an invalid save.

At `b35aeb7` a Windows Vulkan smoke test drove the runner's pointer and click handlers from inside an isolated process and inspected seven successful native frame submissions. The first frame after a valid edit painted the new hover color with the count at 1. A subsequent invalid save produced a file diagnostic. The counter advanced to 2 during the error, retained 2 through repair, and reached 3 with a doubled value of 6 on the next click.

### Warm save-to-submit timing

On 2026-12-01 the two-file counter at `b35aeb7` was measured on Windows 11 Pro 25H2 (build 26200.9974), Intel Core i7-13700K and GeForce GTX 1660 SUPER using Vulkan driver 610.88. The instrumented release build used Rust 1.100.1 for x86-64 MSVC. The window was 560 × 380 physical pixels at scale 1.0.

| Warm samples | Minimum | P50 | P95 | Maximum | Under 100 ms |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 80 | 1.24 ms | 19.51 ms | 40.02 ms | 42.64 ms | 80 |

The writer changed the card background to a unique color on each save. It flushed a sibling file on NTFS, closed it and atomically replaced `styles.wf`. Two readings of the same monotonic clock bracketed the interval from the return of the rename to the first return of the native presenter with `FrameStatus::Rendered` and the matching candidate color. This includes the watcher, compilation, migration, layout and GPU submission. The endpoint precedes confirmation of physical display. The desktop showed a lock screen before sampling.

After eight warm-up saves, the writer varied its delay from 0 to 39 ms relative to the polling cycle. Each save waited for the preceding generation to submit. The CSV includes the requested delay, the observed time from the last poll start to the save (`save_phase_ms`), and the save-to-submit duration. Sorting the 80 durations gives the 40th and 76th observations for nearest-rank P50 and P95. These measurements establish the result for this host, backend and workload. [Warm samples](../benchmarks/counter-reload-windows-vulkan.csv)
