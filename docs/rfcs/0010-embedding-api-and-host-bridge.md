# RFC 0010: Embedding API, host events and the asynchronous bridge

- **Status**: Implemented (the `weft-host` API is experimental)
- **Author(s)**: Weft contributors
- **Created**: 2026-12-08
- **Target Milestone**: M3c

## 1. Problem

A `.wf` program runs only inside the `weft` binary, and nothing outside the program can exchange data with it:

- **Root props.** A root prop takes its initializer or its type's default, and nothing can set it.
- **Root callbacks.** Every callback prop of the root component is unbound, so invoking one does nothing.
- **Later data.** There is no way to hand the program data that arrives after start, such as a file that finishes loading or a network response.

[RFC 0006](0006-data-types-and-host-contract.md) fixes the contract for a host:
- the value mapping, including `option<T>` since M3b;
- root callbacks as events, delivered after the outer action's batch;
- host writes and event handling on the UI thread, between frames.

Nothing implements that contract yet:
- `weft-engine`'s API is workspace-internal, and its value type is private.
- The window, event loop, GPU presentation, fonts and the dev watcher live in the `weft-cli` binary.
- The engine cannot leave the UI thread. Its instance tree uses `Rc`, and the reactive runtime stores closures that are not `Send`.

The M3c definition of done is the roadmap's Todo app, whose tasks survive a restart. A host must read and write a file, and pass the tasks into and out of the program.

## 2. Proposed Semantics

### Overview

A new library crate, `weft-host`, holds what `weft-cli` does today besides:
- argument parsing;
- the `check`, `ast` and `ir` output;
- `snapshot`.

That is:
- loading a program, with diagnostics;
- the window and the event loop;
- GPU presentation, fonts and text;
- the optional dev watcher.

`weft-cli` runs `weft run` and `weft dev` through it.

```rust
use std::sync::{Arc, Mutex};
use weft_host::{App, ErrorFlow, HostValue, PatchOp, PathStep, Program};

struct Task { id: i64, title: String, done: bool }       // the host's own model

fn main() -> Result<(), weft_host::Error> {
    let program = Program::load("examples/todo/app.wf")?;
    let mut app = App::new(program);
    app.set_prop("loading", HostValue::Bool(true))?;     // an initial value

    // The host's copy of the `tasks` prop. Every write to `tasks` is queued while this lock is
    // held, and the copy changes only once its write is queued. So the copy and the queue change
    // in the same order, and an index found in the copy is the index the patch meets while every
    // earlier write to `tasks` has applied (see Patches below).
    let tasks = Arc::new(Mutex::new(Vec::<Task>::new()));

    // Binds the root callback `prop on_toggle: action(int, bool)`: a task's id and its new state.
    app.on_event("on_toggle", {
        let tasks = Arc::clone(&tasks);
        move |event, cx| {
            let [HostValue::Int(id), HostValue::Bool(done)] = event.args() else { return };
            let mut tasks = tasks.lock().unwrap();
            let Some(index) = tasks.iter().position(|task| task.id == *id) else { return };
            let path = vec![PathStep::Index(index), PathStep::Field("done".into())];
            let set = PatchOp::Set { path, value: HostValue::Bool(*done) };
            if cx.patch("tasks", vec![set]).is_ok() {
                tasks[index].done = *done;
                // Persisting the change is the host's business, for example on a worker thread.
            }
        }
    })?;

    app.on_error(|error| {
        eprintln!("{error}");
        ErrorFlow::Continue
    });

    let handle = app.handle();                           // Send + Sync + Clone
    std::thread::spawn(move || {
        let loaded = load_tasks();                       // the host's own I/O
        let mut tasks = tasks.lock().unwrap();
        if handle.set_prop("tasks", to_host_value(&loaded)).is_ok() {
            *tasks = loaded;
        }
        let _ = handle.set_prop("loading", HostValue::Bool(false));
    });

    app.run()                                            // owns the event loop until the window closes
}
```

The API is experimental, and the crate has `publish = false`.

### Programs

- **Loading.** `Program::load(entry)` analyzes the entry file and its imports, as `weft run` does. It also records the files it read, for the dev watcher (**Hot reload**).
- **Load errors.** `Error::Load` tells three causes apart. Each keeps its parts, so that a host or the CLI can print it in its own way:
  - error diagnostics anywhere in the import graph, with their sources. `Display` prints them in the text form of `weft check`;
  - an entry file that cannot be read: its path and the I/O error. `Display` prints ``failed to read `<path>`: <error>``;
  - an entry file that declares no component: its path. `Display` prints ``no component found in `<path>` ``.
- **Root component.** It is the first component declared in the entry file, as for `weft run`.

### The app and its handle

An `App` moves through three phases: set-up, running and ended.

- **Set-up.** `App::new(program)` creates no window and no instance. In this phase:
  - `set_prop` gives a root prop its initial value (**Root props**);
  - `on_event` binds a root callback;
  - `on_error` installs the error handler;
  - `watch_sources` turns on the dev watcher;
  - `exit_on_escape` makes the Escape key close the window, as in `weft run` and `weft dev`. It is off by default;
  - `title` and `inner_size` set the window title and its initial size in logical pixels.
    - The defaults are those of `weft run`: the title `Weft — <root component>`, and 560 by 380.
    - The default title follows the root component across reloads, as in `weft dev`. A title the host sets stays.
- **Running.** `run(self)` creates the root instance with the initial values. Then it opens the window and runs the event loop until the window closes.
  - **Platforms.** The rules below are winit 0.30's rules on the desktop platforms that Weft runs on: Windows, macOS, and Unix systems with X11 or Wayland.
  - **The main thread.** The event loop runs on the calling thread, which must be the main thread: winit requires that by default, and `weft-host` does not opt out.
  - **One event loop per process.** winit creates at most one event loop per process, even after it has ended, and its first attempt uses up that allowance whether it succeeds or not.
    - `run` makes that attempt after the root instance has been created. So a `run` that fails before it, such as on a failing initializer, leaves the process free to run another `App`.
    - Once a `run` has attempted to create an event loop, another `App` cannot run.
  - **Failure.** A call after an earlier attempt makes `run` fail with a fatal error.
    - So does a call from another thread: winit panics there, and `run` catches that panic as `weft run` catches start-up panics.
    - Built with `panic = "abort"`, the process aborts instead.
  - **Writes before the first frame.** The first drain comes after the root instance has been created and before the first frame is prepared. The writes queued by then apply in queue order before that frame. A write queued after the first drain still reaches the first frame if another drain runs before that frame is prepared, as when its wake-up is handled first. A write queued while the first frame is being prepared waits for the next drain, after that frame is submitted or abandoned.
  - **Handlers** run on that thread, so long work belongs on another thread. An event handler receives a `Context`, through which it can write root props, request an exit and get a handle.
- **Ended.** The app has ended once `run` has returned, whatever the outcome, or once an `App` has been dropped without `run`.
  - `run` returns `Ok(())` when the window closes or the host requests an exit.
  - It returns `Err` on a fatal error, or when the error handler stops the app (**Errors**).

  Writes and events that are still queued when the app ends are dropped.
- **Handles.** `App::handle()` and `Context::handle()` return an `AppHandle`, which is `Send`, `Sync` and `Clone`.
  - Its `set_prop` and `patch` queue a write from any thread.
  - Its `exit` requests an exit, like closing the window.
  - Once the app has ended, `set_prop` and `patch` return `HostError::Closed`, `exit` does nothing, and `is_closed()` returns `true`.

`App`, `Context` and the engine stay on the UI thread: they are not `Send`.

### Host values

`HostValue` is the Rust form of a `.wf` value, following the mapping of RFC 0006:

| `.wf` type | `HostValue` |
| --- | --- |
| `int` | `Int(i64)` |
| `float` | `Float(f64)`, finite |
| `string` | `String(String)` |
| `bool` | `Bool(bool)` |
| `list<T>` | `List(Vec<HostValue>)` |
| a record type | `Record(Vec<(String, HostValue)>)`: field names and values |
| `option<T>` | `None` or `Some(Box<HostValue>)` |
| `theme` | `Theme(String)`: a theme name |

- **Checking.** A host value is checked against the declared type of the prop, or of the place a patch writes to.
  - There is no conversion. `int` takes only `Int`, and `float` takes only a finite `Float`, so NaN and the infinities fail.
  - Lists, options and records are checked element by element.
  - Checking stops at the first mismatch, and never descends deeper than the declared type.
  - `weft-host` releases every value it rejects without recursion. So a value nested deeper than any type cannot exhaust the stack inside a `weft-host` call. A value it accepts nests no deeper than its declared type, at most 32 levels (`MAX_TYPE_DEPTH`), so an ordinary drop releases it within the stack.
- **Records.**
  - On input:
    - The order of the pairs does not matter. A field the type does not declare fails, and so does a repeated field.
    - A field with a default may be omitted. It takes the stored default of the generation in which the write applies (RFC 0007).
    - A required field that is missing fails.
  - On output, a record lists every field in declaration order.
- **Themes.** A `Theme` names a theme declared in the root component's file or imported into it, by the name it has in that file.
  - The name is resolved when the write applies, in the generation current then (**Root props**).
  - Only a root prop of type `theme` takes one. [RFC 0008](0008-theme-tokens.md) allows `theme` only as the whole type of a field or of a context. A theme therefore never appears inside a list, a record or an option, nor in an event.
  - The built-in theme has no name, so a host cannot name it.
- **Actions.** A prop of an `action` type takes no value. A host binds it instead (**Events**).
- **Limits.** The limits of RFC 0006 and of the language reference apply to a host value as to a value the program builds:
  - a list has at most 65,536 elements;
  - one value holds at most 65,536 list elements, record fields and `some` values, at every nesting level;
  - a string holds at most 1 MiB of UTF-8;
  - the strings a value supplies hold at most 4 MiB in all, the string budget of the root instance. Stored defaults that fill omitted fields do not count, because they are shared (**Budgets**).

  The engine checks a declared type's nesting only at compile time, so a host value is checked against the type itself.

### Root props

- **Initial values.** `App::set_prop` before `run` gives a root prop its initial value: the value the root instance is created with.
  - Initializers that read the prop, such as a `state` initializer, see it.
  - A root prop without one takes its initializer or its type's default.
  - A root prop with neither fails `run` before the first frame. Examples are a prop of a record type with a required field, and a prop of type `theme` without an initializer. The error names the prop, as in RFC 0006: ``root component `App` requires prop `todo` ``.
  - Creating the root instance charges the initial values to its budgets, as it charges the values of initializers. A value over them makes `run` fail before the first frame, with a fatal error. A queued write over them fails when it applies, with a non-fatal error (**Errors**).
  - Only an initial value can supply such a prop: a handle write queued before `run` applies only after the root instance has been created.
- **Writes.** While the app runs, `Context::set_prop` and `AppHandle::set_prop` replace a root prop's value.
  - Only the host writes root props. Assigning a prop in the program is still an error.
  - Initializers run once, as for every prop. So a `state` whose initializer reads a root prop keeps its value when the host writes the prop, including through a handle write queued before `run`.
- **Checks when called.** Each call checks the following against the current generation, and queues nothing if a check fails:
  - the prop exists and is not of an `action` type;
  - the value matches the prop's declared type;
  - the value is within the limits above;
  - the queue has room (**Threading**).

  A failing check returns a `HostError`.
  - The current generation is the one whose frame was submitted last, or, before the first frame, the program the `App` was created with.
  - A reload's generation becomes current when its first frame is submitted. Handles check calls against it once the lifecycle hooks of that submission have run, before the handlers of its events. A call made while those hooks run is still checked against the previous generation. So a candidate that is rejected, or never submitted, never affects the checks.
- **When writes apply.** Queued writes apply on the UI thread between frames, when no frame preparation is open.
  - All writes pending at that moment apply in queue order within one reactive batch. Then the app redraws once.
  - Each write applies whole or not at all.
- **Checks when applied.** Each write is checked again against the generation current when it applies, which may not be the one its call was checked against:
  - the prop must still be a root prop that is not of an `action` type, with a type that accepts the value;
  - omitted record fields take that generation's stored defaults;
  - theme names resolve in that generation's root file;
  - the limits apply to the completed value.
- **Failures when applied.** A write that fails when it applies reports a non-fatal error that names the prop (**Errors**). It changes nothing, and the writes after it still apply. A write fails at that point when:
  - a check when applied fails: the prop is gone or is now an action, its type rejects the value, an omitted field has no default, or a theme name does not resolve;
  - the completed value exceeds a limit, such as a push onto a full list;
  - a budget below is exceeded;
  - a patch's path or index does not resolve (**Patches**);
  - it is a patch to a prop whose earlier write failed, before a whole write of that prop has applied (**Patches**).
- **Budgets.** The root instance retains the values the host writes, under the retained-value budgets of RFC 0007, as it retains a value that an action assigns to a `state` field:
  - the strings a write supplies are new allocations, charged to the root instance's 4 MiB and to the generation's 16 MiB;
  - its list elements, record fields and `some` values are charged to the generation's 1,048,576 cells;
  - stored defaults that fill omitted fields, and the parts of the old value that a patch keeps, are shared and cost nothing again.

  A write is charged for what it allocates anew, before the value it replaces is released:
  - each new list, record or `some` value counts one cell for each of its elements, fields or inner value, and each new string counts its bytes;
  - parts that are already retained are shared and count nothing.

  So the new allocations must fit beside the old value. Clearing a list to `[]` needs no cells. A patch that changes one element of a list of n elements rebuilds that list, which needs n cells.
  - **Credit.** The one exception is a replaced string at the top level that the prop alone holds. Its bytes are credited first, as for an assignment ([docs/threat-model.md](../threat-model.md), section 5). A string that something else also holds, such as a `state` initialized from the prop, earns no credit.
  - **Release.** The replaced value's charges are released once no retained value refers to it.
- **Presses.** A write is a state change like any other for the press rules of [RFC 0007](0007-components-and-control-flow.md). A release runs the action only if it hits the same button occurrence in the frame that is current then.

### Patches

`patch(prop, ops)` changes part of a root prop's value. Both `Context` and `AppHandle` offer it.

- **Paths.** A path leads from the prop's value to the place an operation changes:
  - `PathStep::Field(name)` enters a record field;
  - `PathStep::Index(i)` enters a list element.

  An empty path is the prop's whole value. A path cannot enter an option, because an option value is replaced whole.
- **Operations.**
  - `PatchOp::Set { path, value }` replaces the value at `path`.
  - `PatchOp::Push { path, value }` appends to the list at `path`.
  - `PatchOp::Insert { path, index, value }` inserts into the list at `path`. `index` runs from 0 to the length.
  - `PatchOp::Remove { path, index }` removes from the list at `path`. `index` must be below the length.
- **Meaning.** A patch produces the value that writing the whole result with `set_prop` would produce:
  - with the same type rules;
  - with the same reactive effect: everything that reads the prop updates, and keyed `for` loops keep their instances by key.
- **Cost.** A patch differs from the whole write only in what it costs:
  - the parts of the old value that a patch leaves untouched stay shared and are not charged again, while a whole write supplies new copies of them;
  - a patch rebuilds only the lists and records on its paths, each charged as a new allocation (**Root props**, **Budgets**);
  - so a patch can succeed where the whole write would exceed a budget;
  - it also saves converting, checking and sending the untouched parts.
- **Checks when called.** Each call checks the following before it queues anything:
  - the field names on the path;
  - that index steps and list operations meet lists;
  - the value types;
  - the limits on each new value.
- **When it applies.** The operations run in order against the current value.
  - Each path is resolved then, against the generation current then. A field step selects a field by its name, not by the position it had when the call was checked, so a reload that reorders fields does not redirect a patch. A field the type no longer has fails the whole patch.
  - The list-length and value-size limits apply to the value that results from all of them, checked once before it is committed. So a push onto a full list fails, while a push followed by a removal that leaves the list within the limit succeeds.
  - An unresolved path, an index out of range, or a result over a limit fails the whole patch, and none of its operations applies.
- **Indexes.** An index addresses the value as it is when the patch applies, which can differ from the value a user saw:
  - an earlier queued write may have moved the item;
  - a click carries the loop bindings of the frame it hit (RFC 0007).

  So events should identify items by a stable key. A host that patches a prop should keep its own copy of the prop, changed in the order of the writes it queues, to turn a key into the index the patch will meet, as the overview does.
- **Failed writes stop patches.** Once a write to a prop fails when it applies, every later patch to that prop fails without applying, until a whole write of the prop applies.
  - So a patch applies only when every earlier write to its prop has applied, and an index taken from a host's copy cannot reach the wrong item after a failure.
  - A host resumes patching by writing its whole copy with `set_prop`.

### Events

- **Binding.** `App::on_event(name, handler)` binds the root callback prop `name` before `run`.
  - It fails with a `HostError` if `name` is not a root prop of an `action` type, or if `name` is already bound.
  - A root callback that the host does not bind stays a no-op, as RFC 0006 specifies.
- **Forwarding.** A bound root callback keeps its binding when the root passes it on unchanged, to a child's callback prop or as `on_click`. Invoking it anywhere queues the event under the root prop's name.
- **Queueing.** Each successful invocation of a bound root callback queues an event with the prop's name and its argument values.
  - The arguments are evaluated as RFC 0006 specifies, so each has its parameter's type: an `int` argument for a `float` parameter arrives as a `Float`.
  - The event holds copies, converted to host values, so it keeps no engine memory alive.
- **Bound.** Undelivered events hold at most:
  - 65,536 events;
  - 16 MiB of copied string bytes: the prop names, the strings in the arguments, and the field names of the records in them;
  - 1,048,576 cells: the arguments, and the list elements, record fields and `some` values inside them.

  The bound covers every event awaiting delivery, including the events of all hooks of one frame submission.
  - An invocation whose event would exceed it fails before anything is copied, with an evaluation error, so its action or hook fails as usual.
  - The events queued before it are still delivered.
- **Delivery.** Events are delivered on the UI thread before the next frame, after the outer action that queued them has ended:
  - after a click's action;
  - after all lifecycle hooks of a frame submission have run.

  The handlers run in invocation order, one call per event.
  - Invocations before a failing statement are delivered too, like the assignments before it (RFC 0006).
  - A handler receives the event and a `Context`. Its writes queue like any write, and apply after the last handler of the delivery returns.
  - A handler returns nothing. A host answers an event by writing a root prop later, either from the handler or from another thread.

### Errors

- **Fatal errors** end `run` with `Err(Error)`:
  - window, GPU and text-engine startup failures, and a failure to create the event loop or to start the dev watcher;
  - initializers, record defaults and context defaults that fail before the first frame;
  - a root prop without a value, and initial values that exceed a budget;
  - a failing first frame;
  - presentation and resize errors at any time, and a GPU device that cannot be recovered;
  - an event loop that exits with an error;
  - a panic in an event or error handler that unwinds. The panic hook runs as for any panic. Then the app closes the window, and `run` returns the error. Built with `panic = "abort"`, the process aborts instead, as Rust specifies.
- **Non-fatal errors** go to the error handler, and the app keeps running:
  - a failing click action or lifecycle hook, which keeps the assignments made before the failure;
  - a failing frame after the first one, which keeps the last submitted frame;
  - a write that fails when it applies;
  - under the dev watcher:
    - a save with source errors;
    - an entry file that cannot be read, or that no longer declares a component;
    - a rejected reload candidate.
- **Order.**
  - After an outer action, or after the hooks of a frame submission, the app first delivers the events they queued, then reports their errors in order.
  - After the writes of one drain have applied, their batch completes before any of their failures is reported.
  - Handlers never run inside a reactive batch.
- **The handler.** `App::on_error(handler)` installs a handler that receives each non-fatal error. It returns `ErrorFlow::Continue` or `ErrorFlow::Stop`.
  - `Stop` ends the app once the handler returns, and `run` returns that error.
  - Errors not yet reported are dropped, as are queued writes and undelivered events.
- **Without a handler.** Each non-fatal error is printed to stderr as `weft run` and `weft dev` print it today. The forms, escaping included, are those of [docs/language.md](../language.md), "Messages from `run` and `dev`". A write that fails when it applies prints `host write failed: <prop>: <reason>`.
- **`Error`.**
  - `is_fatal()` tells fatal from non-fatal errors.
  - `prop()` returns the prop that a failed host write names, so a host can write it whole again.
  - Its `Display` gives the text that `weft run` and `weft dev` print, without the prefixes and escaping that the CLI adds to fatal errors: `runtime error: ` for `run` and `error: ` for `dev`.
- **`HostError`** is what a set-up call, a write or a patch returns when its checks fail. It converts into `Error`, so `?` works in a `main` that returns `Result<(), Error>`.

### Threading and the asynchronous bridge

- **Queue.** Writes from handles and from contexts enter one queue.
  - Writes from one thread apply in the order that thread queued them.
  - Writes from different threads apply in the order they entered the queue.
- **Wake-up.** The first write queued after a drain wakes the event loop through winit's event-loop proxy. Writes that arrive before the drain need no further wake-up and apply together.
  - Drains happen only between frames. A write queued while a frame is being prepared waits for the drain after that frame is submitted or abandoned.
  - Every write queued before the app ends applies at a later drain, unless the app ends first.
- **Bound.** Pending writes hold at most:
  - 65,536 calls;
  - 16 MiB of string bytes, counting the prop names, the strings in values, the field names of records and the field names in paths;
  - 1,048,576 entries, counting the list elements, record fields and `some` values in values, and the operations and path steps of patches.

  A call that would exceed one of these fails with `HostError::QueueFull` and queues nothing. Each string, list, record and path that a call passes is shrunk with `shrink_to_fit` when it is queued, and the bound counts byte lengths and entries, not the allocator's capacity. The bound covers the writes waiting in the queue. A drain takes them all out before it applies them, so new writes can queue while a drained batch applies.
- **Task states.** A program shows loading, results and failures through ordinary props, such as `prop loading: bool`, `prop tasks: list<Task>` and `prop error: option<string>`. No new language feature is needed. A patch cannot enter an option, so a prop of a type such as `option<list<Task>>` is written whole.
- **Cancellation.**
  - A program asks the host to cancel work through an event, such as `on_cancel`.
  - A worker thread learns that the app has ended from `HostError::Closed` or `is_closed()`.
  - A reload cancels nothing.

### Hot reload

`App::watch_sources()` turns on the dev watcher of `weft dev`, with the reload rules of [RFC 0003](0003-hot-reload-state-identity.md) and RFC 0007.

- **The starting point.** The watcher starts from the files that `Program::load` read, as they were then. So a save made between `Program::load` and `run` reloads once the app runs, or reports its errors.

A candidate generation also takes over what the host has set:

- **Props.** A root prop that the host has written, initial values included, keeps its value if the new root component declares a prop of that name with an identical type.
  - Types are identical under the rule for `state` migration. A record type is identical when its defining file, name, field names, field order and field types all match. Field defaults do not count, so writes still queued are checked again when they apply (**Root props**).
  - The value is kept even when the root component's name changes. `state` migrates only while the root keeps its name.
  - A `theme` value is kept while the candidate still declares that theme, identified by its defining file and name.
  - A prop whose patches have stopped after a failed write (**Patches**) stays so across reloads, whether or not its value is kept, until a whole write applies.
- **Bindings.** A binding is kept when the new root component declares a callback prop of that name with identical parameter types.
- **Rejection.** A candidate that cannot keep a written value or a binding is rejected, like a candidate whose default fails. The error names the prop, and the active generation stays.

The kept values are charged to the candidate's budgets, as migrated `state` is.

### Crate boundaries

- **`weft-host`** owns the public embedding API. It depends on:
  - `weft-syntax`;
  - `weft-compiler`;
  - `weft-engine`;
  - `weft-layout`;
  - `weft-render` with its `gpu` feature;
  - `winit`.

  It must not depend on `weft-lsp`. It also exports the text form of diagnostics, so that `weft check`, `weft dev` and hosts print the same lines.
- **`weft-cli`** depends on `weft-host` for `run`, `dev` and the text form of diagnostics. It keeps the following:
  - argument parsing;
  - the `check`, `ast` and `ir` output;
  - `snapshot`, which needs `weft-render`'s text engine but no window.
- **`weft-engine`** gains the host values, root-prop writes and patches, the event queue and the error kinds. It stays windowless, and its dependency gate is unchanged.
  - `HostValue`, the event type and the patch types are defined in `weft-engine`. `weft-host` re-exports them as part of its API.
  - The rest of the engine's API stays workspace-internal.
- **Process-wide state.** `weft-host` takes over the startup guards of `weft-cli`.
  - On its first guarded call, it wraps the process's panic hook once.
  - The wrapper calls the previous hook, except while a guarded call runs on the current thread.
  - Handler panics are caught without that suppression, so the hook reports them.
  - With `WEFT_LOG_GPU_INFO` set, it prints the GPU adapter line to stdout, as `weft run` does today.

## 3. Alternatives Considered

- **A store provided by the CLI.** `weft run app.wf --data tasks.txt` would fill named root props from a file, and write the file back when the root invokes an agreed callback.
  - It commits to no Rust API, but conventions take the place of one.
  - The CLI would need its own value file format, and there would be no path for data that arrives later.
  - An embedding API would still be needed, and the store would become legacy.
- **Deferred persistence.** M3c would ship input and scrolling only, and the Todo app would keep its tasks in memory. The roadmap's definition of done would change.
- **Synchronous replies.** A handler that returns a value to the invoking action would run host code in the middle of a batch:
  - a write from it would nest a batch;
  - host I/O there would block the UI thread;
  - an action's result would depend on host code, which headless tests and hot reload cannot reproduce.

  Elm's ports, Flutter's platform channels and Tauri's commands answer asynchronously for the same reasons. Pure host functions, declared separately, could follow in a later RFC.
- **Errors through one channel.**
  - A `Result` alone cannot report errors that leave the app running.
  - A handler alone would make a failed start look like a run that never ended.
  - For comparison: winit, eframe and Slint end `run` with a `Result`, and wgpu reports uncaptured errors and device loss through callbacks.
- **Whole values only.** Streaming updates, such as appending one item, would resend, convert and check whole lists.
- **Patches charged like the whole write.** Charging a patch as if it resent the whole value would make it as costly as the resend it exists to avoid.
- **Keyed paths.** Addressing list elements by a key field would survive concurrent inserts from several threads. Index paths are simpler, and a host that keeps its own copy of the prop can turn a key into an index (**Patches**). Keyed paths can be added later.
- **Theme identities fixed at call time.** A queued theme write could keep the declaration that its name meant when the call was checked. A host supplies names, so the name is resolved when the write applies, like every other check that depends on the generation.
- **One handler for all events.** Binding each name lets `on_event` reject a misspelled name. It also keeps RFC 0006's rule that unbound callbacks queue nothing.
- **Dropping incompatible host values on reload.** A reload that silently reset a written prop, or stopped delivering a bound event, would hide the change. A rejected reload names it.
- **Escape closes every app.** An embedded app with text input would close on a key the user presses to cancel an edit. The CLI keeps the behavior by turning it on.
- **The name `weft`.** It is taken on crates.io by an unrelated crate.

## 4. Compatibility & Migration Impact

- **Programs.** `.wf` programs keep their meaning. Without a host, root callbacks stay no-ops, and root props keep their initializers and defaults.
- **The CLI.** `weft run`, `weft dev`, `weft snapshot`, `weft check`, `weft ast` and `weft ir` keep their stdout, stderr and exit codes byte for byte, escaping included.
  - `weft run` and `weft dev` print each cause of `Error::Load` as they do today:
    - diagnostics in text form;
    - ``error: failed to read `<path>`: <error>`` for an unreadable entry;
    - ``error: no component found in `<path>` `` for an entry without components.
  - `weft dev` keeps escaping CR and LF in its `error:` lines, and `weft run` keeps printing its `error:` lines unescaped.
  - The snapshot JSON keeps schema version 1, and `weft ir` is unchanged.
  - `weft run` and `weft dev` still close on Escape.
- **RFC 0006.** Its host contract stays valid. This RFC adds writes after start, patches and the error handler. RFC 0006's status changes to implemented once host events ship.
- **Dependencies.** `Cargo.lock` gains the new workspace crate. There is no new external dependency, and MSRV is unchanged.
- **API stability.** `weft-engine`'s API stays workspace-internal. `weft-host`'s API is experimental and may change between milestones.

## 5. Acceptance Tests

- **Engine, values.**
  - Every row of the mapping, accepted and rejected:
    - `Int` for `float`, and NaN and the infinities;
    - a missing required field, an omitted field with a default, and an unknown or repeated field;
    - nested lists and options.
  - A theme name declared in the root file, one imported there, and one that is neither.
  - An `action` prop and an unknown prop.
  - Each of these fails when called:
    - a list of 65,537 elements;
    - a value of 65,537 cells;
    - a string over 1 MiB;
    - strings over 4 MiB in all, each below 1 MiB.
  - An omitted string default shared by many records counts toward neither the 4 MiB call-time limit nor the instance budget.
  - A `Some` chain one million deep, checked against `option<int>`, fails with a `HostError`, and the process continues.
- **Engine, writes.**
  - Two queued writes apply in one batch, before one frame.
  - A write that exceeds the root instance's string budget beside the props already held:
    - it fails when it applies and keeps the old value;
    - the next write still applies.
  - Near the quota, with new strings each below 1 MiB:
    - replacing a top-level string that only the prop holds succeeds with the credit;
    - the same replacement fails when a `state` initialized from the prop shares the old string.
  - Initial values: a required prop that the host supplies starts; one left out fails before the first frame with the named error.
  - A `state` initialized from a root prop keeps its value after a write. With a handle write queued before `run`, it sees the initial value.
  - Checks when applied:
    - calls made while a candidate fails are checked against the active generation;
    - after a committed reload that removes the default of a field a queued write omits, the write fails with a non-fatal error;
    - after one that redirects an imported theme name, a queued theme write resolves to the new declaration.
- **Engine, patches.**
  - Each of these is compared with the equivalent whole write: a field of a record in a list, `Push`, `Insert` and `Remove`.
  - A keyed `for` keeps the instances of untouched items.
  - An index that is out of range when the patch applies. A patch whose second operation fails applies none.
  - A push onto a list of 65,536 elements fails when it applies. A push followed by a removal that leaves the list within the limit succeeds.
  - A patch of one field in a list of records whose strings fill most of the budget succeeds where the equivalent whole write fails.
  - At the generation's cell limit, clearing a list to `[]` succeeds, and changing one element of a list fails when the rebuilt list does not fit.
  - After a committed reload that swaps two fields of the same type, a queued patch of `a` changes `a`. After one that removes `a`, the whole patch fails.
  - After a write to a prop fails when it applies, later patches to it fail without applying, also after a reload, until a whole write applies.
  - A path into an option, and a field the type lacks, fail when called.
- **Engine, events.**
  - RFC 0006's test: two bound root callbacks of the same type, invoked in one action before a failing statement, deliver both events in order, each with its prop name.
  - An unbound callback queues nothing.
  - A bound root callback forwarded to a child, and one passed as `on_click`, queue under the root prop's name.
  - An invocation from `on_mount` is delivered after the hooks of its submission.
  - A handler's write applies after the last handler of its delivery and before the next frame.
  - Invocations beyond the event bound fail their action at that invocation and keep the earlier events, also across several hooks of one submission.
- **Engine, reload.**
  - A written prop and a binding survive a reload with identical types, including one that renames the root component.
  - A reload that changes either type is rejected, names the prop and keeps the active generation.
- **Host.**
  - **Queue:**
    - writes from two threads keep each thread's order;
    - a write beyond the queue bound, and a patch with more operations than the bound, fail with `QueueFull`;
    - repeated scalar writes to a prop with a long name reach the bound, and a small value passed in an oversized buffer is kept at about its length;
    - a write queued before `run` is seen by the first frame, while one queued during the first frame's preparation, for example from the host's text measurement, is seen by the second frame and not the first.
  - **Ending:**
    - handles report `Closed` after `run` returns, after a failed start, and after an `App` is dropped during set-up;
    - panicking event and error handlers make `run` return a fatal error after the panic hook has run once, in the default unwinding configuration;
    - an action that invokes two bound callbacks and then fails, with an error handler that returns `Stop`: both events are delivered before the handler runs, and `run` returns that error.
  - **Without an error handler,** each non-fatal error prints today's message.
  - **Stale indexes.**
    - A click on an item of the old frame, after a queued insert that applies: the event carries the item's id, and the handler's patch changes that item.
    - With the engine holding `[A, B]`, an insert at the front that fails when it applies, followed by a click on `A` in the old frame: the handler's patch, computed from the host's copy, fails without applying, and `B` stays unchanged.
  - **The watcher.** An imported file edited between `Program::load` and `run`, either validly or with a diagnostic, reloads or reports without another save.
- **CLI.**
  - The existing `cli_contract` and IR golden tests pass unchanged, and so do the unit tests of `weft-cli`, wherever they move.
  - Byte-exact stdout, stderr and exit codes of `weft run` and `weft dev` equal those of `b49ab68`, built for the same platform, for:
    - an unreadable entry;
    - an entry with diagnostics;
    - an entry without components;
    - a failing initializer.

    On platforms whose paths may contain a line break, this includes an unreadable entry with one in its path.
- **Native.**
  - The `run` and `dev` smoke tests of AGENTS.md pass after the crate split, including Escape closing the window.
  - The Todo example, with the input and scrolling of RFC 0011:
    - loads its tasks asynchronously, showing a loading state;
    - adds, toggles and scrolls items;
    - keeps its tasks across a restart.

---

See [README.md](README.md) for the RFC index.
