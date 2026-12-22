use std::path::{Path, PathBuf};
use std::process::Command;

const COUNTER_IR_GOLDEN: &str = include_str!("testdata/counter_ir.golden");
const COMPONENTS_IR_GOLDEN: &str = include_str!("testdata/components_ir.golden");
const CONTROL_FLOW_IR_GOLDEN: &str = include_str!("testdata/control_flow_ir.golden");
const CONTEXT_IR_GOLDEN: &str = include_str!("testdata/context_ir.golden");
const LIFECYCLE_IR_GOLDEN: &str = include_str!("testdata/lifecycle_ir.golden");
const THEMES_IR_GOLDEN: &str = include_str!("testdata/themes_ir.golden");
const TEXT_INPUT_IR_GOLDEN: &str = include_str!("testdata/text_input_ir.golden");
const SCROLL_VIEW_IR_GOLDEN: &str = include_str!("testdata/scroll_view_ir.golden");
const CONDITIONALS_IR_GOLDEN: &str = include_str!("testdata/conditionals_ir.golden");

fn counter_entry_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/counter/app.wf")
}

#[test]
fn cli_ir_output_for_counter_matches_checked_in_golden() {
    let entry = counter_entry_path();
    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .arg("ir")
        .arg(&entry)
        .output()
        .expect("spawn weft binary");
    assert_eq!(
        output.status.code(),
        Some(0),
        "weft ir failed with stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "expected empty stderr, got: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let actual = String::from_utf8(output.stdout).expect("stdout must be UTF-8");
    let expected = COUNTER_IR_GOLDEN.replace("\r\n", "\n");
    if actual != expected {
        panic!("counter IR golden mismatch\n--- expected ---\n{expected}--- actual ---\n{actual}");
    }
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn cli_ir_invalid_graph_writes_zero_stdout_and_reports_wp2_text_diagnostics() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("weft_ir_invalid_test_{pid}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    let _guard = TempDirGuard(dir.clone());
    let entry = dir.join("app.wf");
    let dep = dir.join("styles.wf");

    std::fs::write(
        &entry,
        "import \"styles.wf\" { card }\ncomponent App { view { Column.use(card) } }\n",
    )
    .expect("write app.wf");
    std::fs::write(
        &dep,
        "pub style card { bg: #123 }\ncomponent Unused { view { Text(missing_var) } }\n",
    )
    .expect("write styles.wf");

    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .arg("ir")
        .arg(&entry)
        .output()
        .expect("spawn weft binary");

    assert_eq!(output.status.code(), Some(1));
    assert!(
        output.stdout.is_empty(),
        "expected zero bytes on stdout, got {} bytes",
        output.stdout.len()
    );
    let stderr = String::from_utf8(output.stderr).expect("stderr must be UTF-8");
    let expected_prefix = format!("{}:2:32: error[name.undefined]: ", dep.display());
    assert!(
        stderr.starts_with(&expected_prefix),
        "expected WP2 text diagnostic prefix `{expected_prefix}`, got `{stderr}`"
    );
}

#[test]
fn cli_ir_prints_every_operator_form_with_type_and_span_suffixes() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("weft_ir_operators_test_{pid}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    let _guard = TempDirGuard(dir.clone());
    let entry = dir.join("app.wf");
    let src = concat!(
        "component C { state i = 3 state f = 1.5 state b = true ",
        "derived neg = -i derived inv = !b derived lt = i < f derived same = f != 2.5 ",
        "derived both = b && i > 2 derived either = b || !b ",
        "view { Text(\"x\") } }\n"
    );
    std::fs::write(&entry, src).expect("write app.wf");

    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .arg("ir")
        .arg(&entry)
        .output()
        .expect("spawn weft binary");
    assert_eq!(
        output.status.code(),
        Some(0),
        "weft ir failed with stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let printed = String::from_utf8(output.stdout).expect("stdout must be UTF-8");

    // `@start..end` of bytes `from..to` of the unique `needle` in the source.
    let at = |needle: &str, from: usize, to: usize| {
        let base = src
            .find(needle)
            .unwrap_or_else(|| panic!("missing `{needle}`"));
        format!("@{}..{}", base + from, base + to)
    };
    // f0 = i, f1 = f, f2 = b.
    let expected = [
        format!(
            "= (-f0:int{}):int{}",
            at("-i derived", 1, 2),
            at("-i derived", 0, 2)
        ),
        format!(
            "= (!f2:bool{}):bool{}",
            at("!b derived lt", 1, 2),
            at("!b derived lt", 0, 2)
        ),
        format!(
            "= (f0:int{} < f1:float{}):bool{}",
            at("i < f derived", 0, 1),
            at("i < f derived", 4, 5),
            at("i < f derived", 0, 5)
        ),
        format!(
            "= (f1:float{} != 2.5:float{}):bool{}",
            at("f != 2.5", 0, 1),
            at("f != 2.5", 5, 8),
            at("f != 2.5", 0, 8)
        ),
    ];
    for line in &expected {
        assert!(
            printed.contains(line.as_str()),
            "missing `{line}` in
{printed}"
        );
    }
    // The remaining forms are checked by shape: operator symbol, operand types and suffixes.
    for fragment in [
        " != 2.5:float@",
        "):bool@",
        " && (",
        " > 2:int@",
        " || (!f2:bool@",
    ] {
        assert!(
            printed.contains(fragment),
            "missing `{fragment}` in\n{printed}"
        );
    }
    assert!(!printed.contains("int_to_float"), "{printed}");
}

#[test]
fn cli_ir_prints_records_lists_and_every_new_expression_form() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("weft_ir_records_test_{pid}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    let _guard = TempDirGuard(dir.clone());
    let entry = dir.join("app.wf");
    std::fs::write(
        dir.join("model.wf"),
        "pub record Tag { name: string, weight: float = 1 }\n",
    )
    .expect("write model.wf");
    let src = concat!(
        "import \"./model.wf\" { Tag }\n",
        "record Todo { id: int, tags: list<Tag> = [Tag(name: \"new\")] }\n",
        "component App {\n",
        "  prop on_pick: action(int, list<Todo>)\n",
        "  prop seed: Todo = Todo(id: 1)\n",
        "  state todos: list<Todo> = []\n",
        "  state ratios: list<float> = [7 / 2, 1.5]\n",
        "  derived n = todos.len()\n",
        "  derived tags = seed.tags\n",
        "  derived same = todos == [] && [1] != ratios\n",
        "  view {\n",
        "    Button(\"go\", on_click: {\n",
        "      todos = todos.append(seed.with(id: n))\n",
        "      todos = todos.remove_at(0)\n",
        "      todos = todos.set_at(n, seed)\n",
        "    })\n",
        "  }\n",
        "}\n",
    );
    std::fs::write(&entry, src).expect("write app.wf");

    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .arg("ir")
        .arg(&entry)
        .output()
        .expect("spawn weft binary");
    assert_eq!(
        output.status.code(),
        Some(0),
        "weft ir failed with stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let printed = String::from_utf8(output.stdout).expect("stdout must be UTF-8");

    // Records come first, in the order the module graph declares them, each with its defining
    // file. A field prints its default expression or `required`.
    let expected = concat!(
        "program file=app.wf runnable=c0\n",
        "record r0 pub Tag file=model.wf @0..50\n",
        "  field #0 name: string @17..29 required\n",
        "  field #1 weight: float @31..48 = int_to_float(1:int@47..48):float@47..48\n",
        "record r1 Todo file=app.wf @28..89\n",
        "  field #0 id: int @42..49 required\n",
        "  field #1 tags: list<Tag> @51..87 = list([record(Tag {name=\"new\":string@80..85}):Tag@70..86]):list<Tag>@69..87\n",
        "component c0 App @90..515\n",
        "  field f0 prop on_pick: action(int, list<Todo>) @108..145 = default\n",
        "  field f1 prop seed: Todo @148..177 = record(Todo {id=1:int@175..176}):Todo@166..177\n",
        "  field f2 state todos: list<Todo> @180..208 = list([]):list<Todo>@206..208\n",
        "  field f3 state ratios: list<float> @211..251 = list([int_to_float((7:int@240..241 / 2:int@244..245):int@240..245):float@240..245, 1.5:float@247..250]):list<float>@239..251\n",
        "  field f4 derived n: int @254..277 deps=[f2] = list_len(f2:list<Todo>@266..271):int@266..277\n",
        "  field f5 derived tags: list<Tag> @280..304 deps=[f1] = field_get(f1:Todo@295..299, tags):list<Tag>@295..304\n",
        "  field f6 derived same: bool @307..350 deps=[f3, f2] = ((f2:list<Todo>@322..327 == list([]):list<Todo>@331..333):bool@322..333 && (list([int_to_float(1:int@338..339):float@338..339]):list<float>@337..340 != f3:list<float>@344..350):bool@337..350):bool@322..350\n",
        "  derived_order [f4, f5, f6]\n",
        "  action a0 @387..508 [f2 = list_append(f2:list<Todo>@403..408, record_with(f1:Todo@416..420, {id=f4:int@430..431}):Todo@416..432):list<Todo>@403..433 @395..433, f2 = list_remove_at(f2:list<Todo>@448..453, 0:int@464..465):list<Todo>@448..466 @440..466, f2 = list_set_at(f2:list<Todo>@481..486, f4:int@494..495, f1:Todo@497..501):list<Todo>@481..502 @473..502]\n",
        "  node n0 view[0] Button @364..509 label=\"go\":string@371..375 on_click=a0 style={}\n",
    );
    if printed != expected {
        panic!("records IR mismatch\n--- expected ---\n{expected}--- actual ---\n{printed}");
    }
    // The spans above are byte ranges of the sources written here.
    assert_eq!(&src[69..87], "[Tag(name: \"new\")]");
    assert_eq!(&src[416..432], "seed.with(id: n)");
    assert_eq!(&src[337..340], "[1]");
}

#[test]
fn cli_ir_prints_callback_invocations_and_forwarded_on_click() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("weft_ir_callbacks_test_{pid}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    let _guard = TempDirGuard(dir.clone());
    let entry = dir.join("app.wf");
    let src = concat!(
        "component App {\n",
        "  prop on_done: action\n",
        "  prop on_pick: action(int, float)\n",
        "  state count: int = 1\n",
        "  view {\n",
        "    Column {\n",
        "      Button(\"run\", on_click: {\n",
        "        count = count + 1\n",
        "        on_pick(count, 7 / 2)\n",
        "        on_done()\n",
        "      })\n",
        "      Button(\"fwd\", on_click: on_done)\n",
        "    }\n",
        "  }\n",
        "}\n",
    );
    std::fs::write(&entry, src).expect("write app.wf");

    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .arg("ir")
        .arg(&entry)
        .output()
        .expect("spawn weft binary");
    assert_eq!(
        output.status.code(),
        Some(0),
        "weft ir failed with stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let printed = String::from_utf8(output.stdout).expect("stdout must be UTF-8");

    let expected = concat!(
        "program file=app.wf runnable=c0\n",
        "component c0 App @0..284\n",
        "  field f0 prop on_done: action @18..38 = default\n",
        "  field f1 prop on_pick: action(int, float) @41..73 = default\n",
        "  field f2 state count: int @76..96 = 1:int@95..96\n",
        "  derived_order []\n",
        "  action a0 @149..232 [f2 = (f2:int@167..172 + 1:int@175..176):int@167..176 @159..176, call f1(f2:int@193..198, int_to_float((7:int@200..201 / 2:int@204..205):int@200..205):float@200..205) @185..206, call f0() @215..224]\n",
        "  action a1 @264..271 [call f0() @264..271]\n",
        "  node n0 view[0] Column @110..278 style={}\n",
        "    node n1 view[0].0 Button @125..233 label=\"run\":string@132..137 on_click=a0 style={}\n",
        "    node n2 view[0].1 Button @240..272 label=\"fwd\":string@247..252 on_click=a1 style={}\n",
    );
    if printed != expected {
        panic!("callbacks IR mismatch\n--- expected ---\n{expected}--- actual ---\n{printed}");
    }
    assert_eq!(&src[185..206], "on_pick(count, 7 / 2)");
    assert_eq!(&src[215..224], "on_done()");
    assert_eq!(&src[264..271], "on_done");
}

#[test]
fn cli_ir_output_for_two_file_components_and_slots_matches_golden() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("weft_ir_components_test_{pid}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    let _guard = TempDirGuard(dir.clone());
    let entry = dir.join("app.wf");
    let card_src = concat!(
        "pub component Card {\n",
        "  prop title: string\n",
        "  prop scale: float = 1.0\n",
        "  prop on_pick: action(int, string)\n",
        "  prop on_done: action\n",
        "  view {\n",
        "    Column {\n",
        "      Text(title)\n",
        "      slot\n",
        "      slot(footer)\n",
        "      Button(\"Pick\", on_click: { on_pick(1, title) })\n",
        "      Button(\"Done\", on_click: on_done)\n",
        "    }\n",
        "  }\n",
        "}\n",
    );
    let app_src = concat!(
        "import \"./card.wf\" { Card }\n",
        "component App {\n",
        "  prop on_finish: action\n",
        "  prop on_ratio: action(float)\n",
        "  state picked: int = 0\n",
        "  state msg: string = \"\"\n",
        "  view {\n",
        "    Card(\n",
        "      title: \"Demo\",\n",
        "      scale: 7 / 2,\n",
        "      on_pick: |id, label| {\n",
        "        picked = id\n",
        "        msg = \"{label} #{id}\"\n",
        "        on_ratio(id)\n",
        "      },\n",
        "      on_done: on_finish\n",
        "    ) {\n",
        "      Text(\"Body: {picked}\")\n",
        "      slot(footer) {\n",
        "        Text(msg)\n",
        "      }\n",
        "    }\n",
        "  }\n",
        "}\n",
    );
    std::fs::write(dir.join("card.wf"), card_src).expect("write card.wf");
    std::fs::write(&entry, app_src).expect("write app.wf");

    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .arg("ir")
        .arg(&entry)
        .output()
        .expect("spawn weft binary");
    assert_eq!(
        output.status.code(),
        Some(0),
        "weft ir failed with stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let actual = String::from_utf8(output.stdout).expect("stdout must be UTF-8");
    let expected = COMPONENTS_IR_GOLDEN.replace("\r\n", "\n");
    if actual != expected {
        panic!(
            "components IR golden mismatch\n--- expected ---\n{expected}--- actual ---\n{actual}"
        );
    }
    assert_eq!(&app_src[225..227], "id");
    assert_eq!(&app_src[229..234], "label");
    assert_eq!(&app_src[324..342], "on_done: on_finish");
    assert_eq!(&card_src[173..177], "slot");
    assert_eq!(&card_src[184..196], "slot(footer)");
}

#[test]
fn cli_ir_output_for_control_flow_matches_golden() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("weft_ir_control_flow_test_{pid}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    let _guard = TempDirGuard(dir.clone());
    let entry = dir.join("app.wf");
    let src = concat!(
        "record Todo { id: int, title: string = \"\" }\n",
        "component App {\n",
        "  state mode: int = 0\n",
        "  state todos: list<Todo> = []\n",
        "  state tags: list<string> = []\n",
        "  state chosen: int = 0\n",
        "  view {\n",
        "    Column {\n",
        "      if mode == 0 {\n",
        "        Text(\"Zero\")\n",
        "        RowItem(label: \"Zero\")\n",
        "      } else if mode == 1 {\n",
        "        Text(\"One\")\n",
        "      } else {\n",
        "        Text(\"Other\")\n",
        "        RowItem(label: \"Other\")\n",
        "      }\n",
        "      for todo, idx in todos key todo.id {\n",
        "        Column(gap: idx) {\n",
        "          Text(\"{idx}: {mode}\")\n",
        "          RowItem(\n",
        "            label: todo.title,\n",
        "            scale: idx,\n",
        "            on_pick: |delta| {\n",
        "              chosen = todo.id + idx + delta\n",
        "            }\n",
        "          )\n",
        "        }\n",
        "      }\n",
        "      for tag in tags {\n",
        "        Button(\"{tag}\", on_click: { chosen = chosen + 1 })\n",
        "      }\n",
        "    }\n",
        "  }\n",
        "}\n",
        "component RowItem {\n",
        "  prop label: string\n",
        "  prop scale: float = 1.0\n",
        "  prop on_pick: action(int)\n",
        "  view {\n",
        "    Button(label, on_click: { on_pick(1) })\n",
        "  }\n",
        "}\n",
    );
    std::fs::write(&entry, src).expect("write app.wf");

    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .arg("ir")
        .arg(&entry)
        .output()
        .expect("spawn weft binary");
    assert_eq!(
        output.status.code(),
        Some(0),
        "weft ir failed with stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let actual = String::from_utf8(output.stdout).expect("stdout must be UTF-8");
    let expected = CONTROL_FLOW_IR_GOLDEN.replace("\r\n", "\n");
    if actual != expected {
        panic!(
            "control flow IR golden mismatch\n--- expected ---\n{expected}--- actual ---\n{actual}"
        );
    }
    assert_eq!(&src[399..403], "todo");
    assert_eq!(&src[405..408], "idx");
    assert_eq!(&src[422..429], "todo.id");
    assert_eq!(&src[695..698], "tag");
}

#[test]
fn cli_ir_output_for_context_matches_golden() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("weft_ir_context_test_{pid}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    let _guard = TempDirGuard(dir.clone());
    let entry = dir.join("app.wf");
    let theme_src = concat!(
        "pub context theme: string = \"light\"\n",
        "context depth: int\n",
    );
    let app_src = concat!(
        "import \"./theme.wf\" { theme }\n",
        "context scale: float = 7 / 2\n",
        "component App {\n",
        "  state mode: string = \"dark\"\n",
        "  provide theme = mode\n",
        "  view {\n",
        "    Column {\n",
        "      Badge()\n",
        "    }\n",
        "  }\n",
        "}\n",
        "component Badge {\n",
        "  inject theme\n",
        "  inject scale\n",
        "  derived label: string = \"{theme}@{scale}\"\n",
        "  view {\n",
        "    Text(label)\n",
        "  }\n",
        "}\n",
    );
    std::fs::write(dir.join("theme.wf"), theme_src).expect("write theme.wf");
    std::fs::write(&entry, app_src).expect("write app.wf");

    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .arg("ir")
        .arg(&entry)
        .output()
        .expect("spawn weft binary");
    assert_eq!(
        output.status.code(),
        Some(0),
        "weft ir failed with stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let actual = String::from_utf8(output.stdout).expect("stdout must be UTF-8");
    let expected = CONTEXT_IR_GOLDEN.replace("\r\n", "\n");
    if actual != expected {
        panic!("context IR golden mismatch\n--- expected ---\n{expected}--- actual ---\n{actual}");
    }
    assert_eq!(&theme_src[0..35], "pub context theme: string = \"light\"");
    assert_eq!(&theme_src[36..54], "context depth: int");
    assert_eq!(&app_src[107..127], "provide theme = mode");
    assert_eq!(&app_src[196..208], "inject theme");
}

#[test]
fn cli_ir_output_for_lifecycle_matches_golden() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("weft_ir_lifecycle_test_{pid}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    let _guard = TempDirGuard(dir.clone());
    let entry = dir.join("app.wf");
    let app_src = concat!(
        "component App {\n",
        "  state log: list<string> = []\n",
        "  on_mount { log = log.append(\"app\") }\n",
        "  view {\n",
        "    Column {\n",
        "      Child(label: \"Item\", on_event: |msg| { log = log.append(msg) })\n",
        "    }\n",
        "  }\n",
        "}\n",
        "component Child {\n",
        "  prop label: string\n",
        "  prop on_event: action(string)\n",
        "  state ready: bool = false\n",
        "  on_unmount { on_event(\"bye:{label}\") }\n",
        "  on_mount {\n",
        "    ready = true\n",
        "    on_event(\"hi:{label}\")\n",
        "  }\n",
        "  view {\n",
        "    Button(label, on_click: { on_event(label) })\n",
        "  }\n",
        "}\n",
    );
    std::fs::write(&entry, app_src).expect("write app.wf");

    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .arg("ir")
        .arg(&entry)
        .output()
        .expect("spawn weft binary");
    assert_eq!(
        output.status.code(),
        Some(0),
        "weft ir failed with stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let actual = String::from_utf8(output.stdout).expect("stdout must be UTF-8");
    let expected = LIFECYCLE_IR_GOLDEN.replace("\r\n", "\n");
    if actual != expected {
        panic!(
            "lifecycle IR golden mismatch\n--- expected ---\n{expected}--- actual ---\n{actual}"
        );
    }
    assert_eq!(&app_src[49..85], "on_mount { log = log.append(\"app\") }");
    assert_eq!(
        &app_src[291..329],
        "on_unmount { on_event(\"bye:{label}\") }"
    );
    assert_eq!(
        &app_src[332..390],
        "on_mount {\n    ready = true\n    on_event(\"hi:{label}\")\n  }"
    );
}

#[test]
fn cli_ir_prints_options_methods_and_pattern_branches() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("weft_ir_options_test_{pid}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    let _guard = TempDirGuard(dir.clone());
    let entry = dir.join("app.wf");
    let src = concat!(
        "component App {\n",
        "  state flag: bool = false\n",
        "  state picked: option<int> = none\n",
        "  state ratio: option<float> = some(7 / 2)\n",
        "  state xs: list<int> = [1, 2]\n",
        "  derived has_val = picked.is_some()\n",
        "  derived no_val = picked.is_none()\n",
        "  derived shown = ratio.unwrap_or(0)\n",
        "  derived eq_none = picked == none\n",
        "  view {\n",
        "    if flag {\n",
        "      Text(\"flag\")\n",
        "    } else if some(n) = picked {\n",
        "      for x in xs key x {\n",
        "        Text(\"{n}:{x}\")\n",
        "      }\n",
        "    } else {\n",
        "      Button(\"set\", on_click: { picked = some(1) })\n",
        "    }\n",
        "  }\n",
        "}\n",
    );
    std::fs::write(&entry, src).expect("write app.wf");

    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .arg("ir")
        .arg(&entry)
        .output()
        .expect("spawn weft binary");
    assert_eq!(
        output.status.code(),
        Some(0),
        "weft ir failed with stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let printed = String::from_utf8(output.stdout).expect("stdout must be UTF-8");

    let expected = concat!(
        "program file=app.wf runnable=c0\n",
        "component c0 App @0..506\n",
        "  field f0 state flag: bool @18..42 = false:bool@37..42\n",
        "  field f1 state picked: option<int> @45..77 = none:option<int>@73..77\n",
        "  field f2 state ratio: option<float> @80..120 = some(int_to_float((7:int@114..115 / 2:int@118..119):int@114..119):float@114..119):option<float>@109..120\n",
        "  field f3 state xs: list<int> @123..151 = list([1:int@146..147, 2:int@149..150]):list<int>@145..151\n",
        "  field f4 derived has_val: bool @154..188 deps=[f1] = option_is_some(f1:option<int>@172..178):bool@172..188\n",
        "  field f5 derived no_val: bool @191..224 deps=[f1] = option_is_none(f1:option<int>@208..214):bool@208..224\n",
        "  field f6 derived shown: float @227..261 deps=[f2] = option_unwrap_or(f2:option<float>@243..248, int_to_float(0:int@259..260):float@259..260):float@243..261\n",
        "  field f7 derived eq_none: bool @264..296 deps=[f1] = (f1:option<int>@282..288 == none:option<int>@292..296):bool@282..296\n",
        "  derived_order [f4, f5, f6, f7]\n",
        "  action a0 @473..493 [f1 = some(1:int@489..490):option<int>@484..491 @475..491]\n",
        "  node n0 if @310..500\n",
        "    branch cond=f0:bool@313..317 @310..344\n",
        "      node n1 view[0].branch(0)[0] Text @326..338 label=\"flag\":string@331..337 style={}\n",
        "    branch some(l0 n: int @358..359) = f1:option<int>@363..369 @350..435\n",
        "      node n2 for l1 x: int @382..383 in f3:list<int>@387..389 key l1:int@394..395 @378..429\n",
        "        node n3 view[0].branch(1)[0].for[0] Text @406..421 label=template([l0@413..414, \":\", l1@417..418]):string@411..420 style={}\n",
        "    else\n",
        "      node n4 view[0].else[0] Button @449..494 label=\"set\":string@456..461 on_click=a0 style={}\n",
    );
    if printed != expected {
        panic!("options IR mismatch\n--- expected ---\n{expected}--- actual ---\n{printed}");
    }
    assert_eq!(&src[73..77], "none");
    assert_eq!(&src[109..120], "some(7 / 2)");
    assert_eq!(&src[358..359], "n");
    assert_eq!(&src[363..369], "picked");
}

#[test]
fn cli_ir_prints_flex_style_slots() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("weft_ir_flex_styles_test_{pid}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    let _guard = TempDirGuard(dir.clone());
    let entry = dir.join("app.wf");
    let src = concat!(
        "style box_flex {\n",
        "  color: #112233\n",
        "  grow: 1\n",
        "  shrink: 0\n",
        "  min_width: 40\n",
        "  max_width: 240\n",
        "  min_height: 12\n",
        "  max_height: 96\n",
        "}\n",
        "component App {\n",
        "  view {\n",
        "    Row {\n",
        "      Text(\"all\").use(box_flex)\n",
        "      Text(\"partial\").grow(0.5).max_width(80)\n",
        "      Text(\"none\")\n",
        "    }\n",
        "  }\n",
        "}\n",
    );
    std::fs::write(&entry, src).expect("write app.wf");

    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .arg("ir")
        .arg(&entry)
        .output()
        .expect("spawn weft binary");
    assert_eq!(
        output.status.code(),
        Some(0),
        "weft ir failed with stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let printed = String::from_utf8(output.stdout).expect("stdout must be UTF-8");
    assert!(
        printed.contains(
            "style={color=#112233ff, grow=1, shrink=0, min_width=40, max_width=240, min_height=12, max_height=96}"
        ),
        "unexpected IR:\n{printed}"
    );
    assert!(
        printed.contains("style={grow=0.5, max_width=80}"),
        "unexpected IR:\n{printed}"
    );
    assert!(
        printed.contains("label=\"none\":string@"),
        "unexpected IR:\n{printed}"
    );
    assert!(
        printed
            .lines()
            .any(|line| line.contains("label=\"none\"") && line.ends_with("style={}")),
        "unexpected IR:\n{printed}"
    );
}

#[test]
fn cli_ir_output_for_themes_matches_golden() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("weft_ir_themes_test_{pid}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    let _guard = TempDirGuard(dir.clone());
    let entry = dir.join("app.wf");
    let themes_src = concat!(
        "pub theme dark {\n",
        "  window_bg: #111\n",
        "  text: #f8fafc\n",
        "  gap: 12\n",
        "  font_size: 14.5\n",
        "}\n",
        "pub style card {\n",
        "  bg: theme.surface\n",
        "  padding: theme.button_padding\n",
        "  radius: theme.button_radius\n",
        "  border: (theme.gap, theme.border)\n",
        "  max_width: theme.gap\n",
        "}\n",
    );
    let app_src = concat!(
        "import \"./themes.wf\" { dark, card }\n",
        "theme light {\n",
        "  window_bg: #ffffff\n",
        "  text: #111111\n",
        "}\n",
        "context fallback: theme = light\n",
        "component App {\n",
        "  state current: theme = dark\n",
        "  inject fallback\n",
        "  derived is_dark = current == dark\n",
        "  provide fallback = current\n",
        "  theme = current\n",
        "  view {\n",
        "    Column.use(card) {\n",
        "      Text(\"{is_dark}\").color(theme.text).size(theme.font_size)\n",
        "      Panel(skin: fallback)\n",
        "      Button(\"Switch\", on_click: { current = light }).bg(theme.accent).hover_bg(theme.button_hover_bg).border(1, theme.border)\n",
        "    }\n",
        "  }\n",
        "}\n",
        "component Panel {\n",
        "  prop skin: theme\n",
        "  theme = skin\n",
        "  view {\n",
        "    Text(\"panel\")\n",
        "  }\n",
        "}\n",
    );
    std::fs::write(dir.join("themes.wf"), themes_src).expect("write themes.wf");
    std::fs::write(&entry, app_src).expect("write app.wf");

    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .arg("ir")
        .arg(&entry)
        .output()
        .expect("spawn weft binary");
    assert_eq!(
        output.status.code(),
        Some(0),
        "weft ir failed with stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let actual = String::from_utf8(output.stdout).expect("stdout must be UTF-8");
    let expected = THEMES_IR_GOLDEN.replace("\r\n", "\n");
    if actual != expected {
        panic!("themes IR golden mismatch\n--- expected ---\n{expected}--- actual ---\n{actual}");
    }
    assert_eq!(&themes_src[19..34], "window_bg: #111");
    assert_eq!(&themes_src[37..50], "text: #f8fafc");
    assert_eq!(&themes_src[53..60], "gap: 12");
    assert_eq!(&themes_src[63..78], "font_size: 14.5");
    assert_eq!(&app_src[223..249], "provide fallback = current");
    assert_eq!(&app_src[252..267], "theme = current");
    assert_eq!(&app_src[570..582], "theme = skin");
}

#[test]
fn cli_ir_output_for_text_input_matches_golden() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("weft_ir_text_input_test_{pid}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    let _guard = TempDirGuard(dir.clone());
    let entry = dir.join("app.wf");
    let app_src = concat!(
        "style field_box {\n",
        "  bg: #1e293b\n",
        "  color: #f8fafc\n",
        "  size: 15\n",
        "  radius: 6\n",
        "  border: (1, #334155)\n",
        "  padding_x: 10\n",
        "  padding_y: 6\n",
        "  bold: true\n",
        "}\n",
        "component App {\n",
        "  state draft: string = \"\"\n",
        "  state slot_draft: string = \"\"\n",
        "  state submitted: int = 0\n",
        "  view {\n",
        "    Column {\n",
        "      TextInput(draft, placeholder: \"Add task\", on_change: |next| { draft = next }, on_submit: { submitted = submitted + 1 })\n",
        "      TextInput(bind: draft)\n",
        "      TextInput(draft).use(field_box).grow(1)\n",
        "      Forwarder(value: draft, on_edit: |v| { draft = v })\n",
        "      Frame {\n",
        "        TextInput(bind: slot_draft)\n",
        "      }\n",
        "    }\n",
        "  }\n",
        "}\n",
        "component Forwarder {\n",
        "  prop value: string = \"\"\n",
        "  prop on_edit: action(string)\n",
        "  view {\n",
        "    TextInput(value, on_change: on_edit)\n",
        "  }\n",
        "}\n",
        "component Frame {\n",
        "  view {\n",
        "    Column {\n",
        "      slot\n",
        "    }\n",
        "  }\n",
        "}\n",
    );
    std::fs::write(&entry, app_src).expect("write app.wf");

    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .arg("ir")
        .arg(&entry)
        .output()
        .expect("spawn weft binary");
    assert_eq!(
        output.status.code(),
        Some(0),
        "weft ir failed with stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let actual = String::from_utf8(output.stdout).expect("stdout must be UTF-8");
    let expected = TEXT_INPUT_IR_GOLDEN.replace("\r\n", "\n");
    if actual != expected {
        panic!(
            "text_input IR golden mismatch\n--- expected ---\n{expected}--- actual ---\n{actual}"
        );
    }
    assert_eq!(&app_src[281..286], "draft");
    assert_eq!(&app_src[301..311], "\"Add task\"");
    assert_eq!(&app_src[407..418], "bind: draft");
    assert_eq!(&app_src[413..418], "draft");
    assert_eq!(&app_src[556..572], "bind: slot_draft");
    assert_eq!(&app_src[562..572], "slot_draft");
    assert_eq!(&app_src[714..721], "on_edit");
}

#[test]
fn cli_ir_output_for_scroll_view_matches_golden() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("weft_ir_scroll_view_test_{pid}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    let _guard = TempDirGuard(dir.clone());
    let entry = dir.join("app.wf");
    let app_src = concat!(
        "style list_panel {\n",
        "  bg: #0f172a\n",
        "  radius: 10\n",
        "  border: (1, #334155)\n",
        "  grow: 1\n",
        "}\n",
        "component App {\n",
        "  state draft: string = \"\"\n",
        "  state pad: int = 8\n",
        "  view {\n",
        "    ScrollView(gap: 6, padding: pad, align: stretch, width: 320, height: 180).use(list_panel) {\n",
        "      TextInput(bind: draft, placeholder: \"Add item\")\n",
        "      Forwarder(value: draft, on_edit: |v| { draft = v })\n",
        "      ScrollView(gap: 4) {\n",
        "        Button(\"Item 1\")\n",
        "        Button(\"Item 2\")\n",
        "      }\n",
        "    }\n",
        "  }\n",
        "}\n",
        "component Forwarder {\n",
        "  prop value: string = \"\"\n",
        "  prop on_edit: action(string)\n",
        "  view {\n",
        "    TextInput(value, on_change: on_edit)\n",
        "  }\n",
        "}\n",
    );
    std::fs::write(&entry, app_src).expect("write app.wf");

    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .arg("ir")
        .arg(&entry)
        .output()
        .expect("spawn weft binary");
    assert_eq!(
        output.status.code(),
        Some(0),
        "weft ir failed with stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let actual = String::from_utf8(output.stdout).expect("stdout must be UTF-8");
    let expected = SCROLL_VIEW_IR_GOLDEN.replace("\r\n", "\n");
    if actual != expected {
        panic!(
            "scroll_view IR golden mismatch\n--- expected ---\n{expected}--- actual ---\n{actual}"
        );
    }
    assert_eq!(&app_src[177..189], "padding: pad");
    assert_eq!(&app_src[266..277], "bind: draft");
    assert_eq!(&app_src[292..302], "\"Add item\"");
    assert_eq!(&app_src[384..385], "4");
    assert_eq!(&app_src[579..586], "on_edit");
}

#[test]
fn cli_ir_output_for_conditionals_matches_golden() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("weft_ir_conditionals_test_{pid}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp test dir");
    let _guard = TempDirGuard(dir.clone());
    let entry = dir.join("app.wf");
    let app_src = concat!(
        "theme light {\n",
        "  window_bg: #ffffff\n",
        "  text: #111111\n",
        "}\n",
        "theme dark {\n",
        "  window_bg: #111111\n",
        "  text: #eeeeee\n",
        "}\n",
        "style s_hi {\n",
        "  color: theme.text\n",
        "  bold: true\n",
        "}\n",
        "style s_mid {\n",
        "  color: #475569\n",
        "}\n",
        "style btn_done {\n",
        "  bg: theme.accent\n",
        "  hover_bg: #38bdf8\n",
        "}\n",
        "style btn_compact {\n",
        "  padding_x: 8\n",
        "  padding_y: 4\n",
        "}\n",
        "record Item {\n",
        "  id: int = if true { 1 } else { 2 },\n",
        "}\n",
        "context skin: theme = if true { dark } else { light }\n",
        "component App {\n",
        "  state flag: bool = true\n",
        "  state n: int = 1\n",
        "  derived level: string = if n > 90 { \"high\" } else if n > 50 { \"medium\" } else { \"low\" }\n",
        "  derived ratio = if flag { 7 / 2 } else { 1.5 }\n",
        "  derived picked = if flag { none } else { some(1) }\n",
        "  theme = if flag { dark } else { light }\n",
        "  view {\n",
        "    Column(gap: if flag { 4 } else { 8 }, padding: if flag { 6 } else { 12 }) {\n",
        "      Text(if n == 1 { \"1 item\" } else { \"{n} items\" })\n",
        "        .size(14)\n",
        "        .use(if n > 90 { s_hi } else if n > 50 { s_mid })\n",
        "      Button(if flag { \"[x]\" } else { \"[ ]\" }, on_click: { flag = !flag })\n",
        "        .use(if flag { btn_done } else { btn_compact })\n",
        "        .shrink(0)\n",
        "    }\n",
        "  }\n",
        "}\n",
    );
    std::fs::write(&entry, app_src).expect("write app.wf");

    let output = Command::new(env!("CARGO_BIN_EXE_weft"))
        .arg("ir")
        .arg(&entry)
        .output()
        .expect("spawn weft binary");
    assert_eq!(
        output.status.code(),
        Some(0),
        "weft ir failed with stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let actual = String::from_utf8(output.stdout).expect("stdout must be UTF-8");
    let expected = CONDITIONALS_IR_GOLDEN.replace("\r\n", "\n");
    if actual != expected {
        panic!(
            "conditionals IR golden mismatch\n--- expected ---\n{expected}--- actual ---\n{actual}"
        );
    }
    assert_eq!(&app_src[322..346], "if true { 1 } else { 2 }");
    assert_eq!(&app_src[372..403], "if true { dark } else { light }");
    assert_eq!(
        &app_src[491..554],
        "if n > 90 { \"high\" } else if n > 50 { \"medium\" } else { \"low\" }"
    );
    assert_eq!(&app_src[573..603], "if flag { 7 / 2 } else { 1.5 }");
    assert_eq!(&app_src[623..656], "if flag { none } else { some(1) }");
    assert_eq!(&app_src[667..698], "if flag { dark } else { light }");
    assert_eq!(&app_src[724..748], "if flag { 4 } else { 8 }");
    assert_eq!(&app_src[759..784], "if flag { 6 } else { 12 }");
    assert_eq!(
        &app_src[799..842],
        "if n == 1 { \"1 item\" } else { \"{n} items\" }"
    );
    assert_eq!(&app_src[878..884], "n > 90");
    assert_eq!(&app_src[902..908], "n > 50");
    assert_eq!(&app_src[933..965], "if flag { \"[x]\" } else { \"[ ]\" }");
    assert_eq!(&app_src[1011..1015], "flag");
}
