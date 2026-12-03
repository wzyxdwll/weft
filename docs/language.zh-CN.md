# Weft 语言参考

[English](language.md) | **简体中文**

本文档描述当前已实现的 `.wf` 语言（M2.5）。规划中的能力列于[尚未实现](#十三尚未实现)及[路线图](../ROADMAP.zh-CN.md)。文档中的每个 `.wf` 示例均由 `crates/weft-compiler/tests/language_reference.rs` 针对编译器自动校验。

## 一、状态与范围

当前实现的 `.wf` 语言支持文件级样式声明、跨文件样式导入、带 `prop`/`state`/`derived` 字段的组件声明、算术表达式、字符串模板、四个内置视图元素（`Column`、`Row`、`Text`、`Button`）、前置样式修饰符以及内联 `on_click` 动作块。编译器校验整个可达模块图，并在模块图无错误时将其降级为由 `weft-engine` 求值的可执行程序。

本文档中的每个 `weft` 代码块都是完整且不含导入的 `.wf` 文件，由 `weft_compiler::analyze_source` 检查。每个代码块正上方的标记注释标明了期望结果：`ok`，或编译器按升序排列产出的诊断码列表。

后续计划（包括组件组合、控制流、输入控件与主题令牌）汇总于第十三节，并在[路线图](../ROADMAP.zh-CN.md)中跟踪。

下面的示例展示了一个有效的计数器组件，包含字段、派生状态、布局元素、修饰符与点击动作（`weft check` 无诊断错误）：

<!-- check: ok -->
```weft
component Counter {
    prop title: string = "Clicks"
    state count: int = 0
    state step: int = 1
    derived doubled: int = count * 2

    view {
        Column(gap: 12, align: center) {
            Text(title).size(20).bold()
            Text("Count: {count}, doubled: {doubled}")
            Row(gap: 8) {
                Button("-1", on_click: { count = count - step })
                Button("+1", on_click: { count = count + step })
                Button("Reset", on_click: { count = 0 })
            }
        }
    }
}
```

## 二、词法结构

### 编码、空白与注释

源文件采用 UTF-8 编码。任意 Unicode 空白字符（`char::is_whitespace`）均作为词法记号的分隔符。

单行注释以 `//` 开头，延伸至下一个 LF（`\n`）或文件末尾。单独的 CR（`\r`）不会结束注释。当前不支持块注释（`/* ... */`），`/*` 会报语法错误。

### 标识符、保留字与声明边界

名称仅限 ASCII 字符，形式为 `[A-Za-z_][A-Za-z0-9_]*`。词法记号开头若出现非 ASCII 字母会报 `syntax.character`；但紧跟在 `#` 之后时，它会被归入颜色记号的字符序列中。

保留字为 `component`、`prop`、`state`、`derived`、`view`、`true` 和 `false`。

声明边界遵循上下文规则：

- 在文件顶层，`import`、`style` 和 `pub` 会分发到对应的声明解析器，即使后续记号格式有误。
- 在声明内部，后接引号路径的 `import`，以及 `style NAME {` 或 `pub style NAME {`，仍会开启新声明。解析器在这样的边界上拒绝将其作为普通名称，组件、视图和元素循环也会在此停止，从而提前结束外层结构并报 `syntax.expected`（例如 `view { style Row {} }` 会产生四条 `syntax.expected` 诊断）。
- 在声明内部的其余位置，`import`、`pub` 和 `style` 均为普通名称。字段可以命名为 `style`、`import` 或 `use`。
- `use` 是样式属性名，不是保留字。

### 字面量与标点

- **整数**由 ASCII 十进制数字组成，数值必须落在有符号 64 位整数（`i64`）范围内，超出范围报 `syntax.number`。整数字面量不含正负号，也不含数字分隔符。
- **浮点数**由一位或多位 ASCII 十进制数字、`.` 以及零位或多位 ASCII 十进制数字组成，因此 `1.` 是合法的浮点字面量。前导小数点形式（如 `.5`）和指数形式（如 `1e3`）不是浮点数：数字记号仅以 ASCII 数字开头，因此 `.5` 会被切分为 `.` 与 `5`，`1e3` 会被切分为 `1` 与名称 `e3`，并根据外层语法产生 `syntax.expected`。浮点字面量必须可转换为有限 `f64`，否则词法分析器报 `syntax.number`。
- **字符串**用双引号（`"..."`）包裹，可跨行书写。识别的转义序列为 `\n`、`\t`、`\"` 和 `\\`。其余转义字符均表示字符本身，例如 `\q` 的结果为 `q`。未闭合的字符串报 `syntax.string`。
- **导入路径**在名称 `import` 后紧跟 `"` 时启动，无论 `import` 出现在何处。导入路径不支持转义序列，且必须在同一行内闭合，否则报 `syntax.import_path`。
- **颜色**以 `#` 开头，随后连续吞入所有满足 `char::is_alphanumeric()` 的字符以及 `_`。该序列必须恰好为 3、6 或 8 位 ASCII 十六进制数字（不区分大小写），否则报 `syntax.color`（`#abcg` 和 `#abcé` 各自只报一条 `syntax.color`）。3 位数字会将每位十六进制数字重复一次，6 位表示不透明度为 255 的 RGB，8 位表示 RGBA；通道采用非预乘 sRGB。颜色仅可作为样式值，出现在表达式中会报语法错误。
- **标点**记号包括 `{`、`}`、`(`、`)`、`.`、`:`、`,`、`=`、`+`、`-`、`*` 和 `/`。

下面的示例包含合法的整数、浮点数、布尔值、字符串、颜色字面量及单行注释（`weft check` 通过）：

<!-- check: ok -->
```weft
// A comment runs to the end of the line.
component Literals {
    state whole: int = 42
    state ratio: float = 0.5
    state shown: bool = true
    state label: string = "Tab:\tQuote:\" Backslash:\\"
    view { Text(label).color(#38bdf8) }
}
```

## 三、语法

```ebnf
(* Syntactic grammar over lexer tokens. Whitespace and comments may appear
   before, between and after tokens. *)
file        = { import | style | component } ;

import      = "import" import_path "{" name { "," name } [ "," ] "}" ;
style       = [ "pub" ] "style" name "{" { style_entry } "}" ;
style_entry = name ":" ( style_value | style_args ) ;
style_args  = "(" [ style_value { "," style_value } [ "," ] ] ")" ;
style_value = [ "-" ] ( integer | float ) | color | boolean | name ;

component   = "component" name "{" { field | view } "}" ;
field       = ( "prop" | "state" | "derived" ) name [ ":" name ] [ "=" expression ] ;
view        = "view" "{" { element } "}" ;
element     = name [ "(" [ argument { "," argument } [ "," ] ] ")" ]
              { "." name style_args }
              [ "{" { element } "}" ] ;
argument    = [ name ":" ] expression ;

expression  = term { ( "+" | "-" ) term } ;
term        = primary { ( "*" | "/" ) primary } ;
primary     = name | integer | float | boolean | string
            | "(" expression ")" | action ;
action      = "{" { name "=" expression [ "," ] } "}" ;

(* Lexical grammar. The notes after this block add rules that it does not show. *)
name        = ( letter | "_" ) { letter | digit | "_" } ;  (* not a reserved word *)
integer     = digit { digit } ;  (* fits in a signed 64-bit integer *)
float       = digit { digit } "." { digit } ;  (* converts to a finite 64-bit float *)
boolean     = "true" | "false" ;
string      = '"' { character - ( '"' | "\" ) | "\" character } '"' ;
import_path = '"' { character - ( '"' | CR | LF ) } '"' ;
color       = "#" ( 3 * hex | 6 * hex | 8 * hex ) ;
comment     = "//" { character - LF } ;
letter      = "A" | ... | "Z" | "a" | ... | "z" ;
digit       = "0" | ... | "9" ;
hex         = digit | "A" | ... | "F" | "a" | ... | "f" ;
```

以下规则位于 EBNF 记法之外：

- **词法记号。** 语法产生式作用于词法记号流（第二节）。空白和注释可以出现在文件首尾以及任意两个记号之间。
- **声明边界。** 在文件顶层，`import`、`style` 和 `pub` 开启新声明。在声明内部，引号路径之前的 `import`，以及 `style NAME {` 或 `pub style NAME {`，仍会开启新声明。其他产生式中的 `name` 不会以此类序列开头，因此 `view { style Row {} }` 会被解析为未闭合的 `view` 后接 `style` 声明，而不是两个元素，并报告 `syntax.expected`。
- **产生式未体现的词法规则。**
  - 紧跟在名称 `import` 之后的 `"` 会启动 `import_path`。
  - `color` 会吞入 `#` 之后连续的 `char::is_alphanumeric()` 字符及 `_`。
  - `comment` 仅在 LF 或文件末尾结束。
  - `float` 必须可转换为有限 `f64`。
- **范围。** 该文法仅描述可正常解析的语法，不包含错误恢复行为。语法之上的语义规则见第四节至第十节。
- **优先级。** `*` 和 `/` 的优先级高于 `+` 和 `-`。四个二元运算符均为左结合。
- **运算符。** 表达式中没有一元运算符。前置 `-` 仅允许出现在 `style_value` 的数字之前。
- **分隔符。** 参数列表和导入列表的各项之间需要逗号，且允许一个尾随逗号。在 `action` 块中，赋值语句之间的逗号可选。样式条目和组件字段之间没有分隔符。
- **修饰符。** 修饰符位于可选参数列表之后、子元素块之前；放在子元素块之后会报语法错误。每个修饰符都必须带括号，例如不带 `()` 的 `.bold` 是语法错误。
- **嵌套深度限制。** `parse()` 允许的最大嵌套深度为 64，覆盖元素嵌套、括号表达式、动作块以及运算符链高度；超限报 `syntax.depth`。`parse_with_max_depth` 将调用方传入的深度钳制在 `1..=256`。

## 四、文件、导入与组件

### 声明与导入

`.wf` 文件可以按任意顺序包含 `import`、`style` 和 `component` 声明。样式可以在同文件声明之前被引用。

`FileResolver` 将项目根目录锚定在入口文件规范化目标（解析符号链接与联结后的入口路径）所在的目录。入口文件本身可以使用任意文件名（例如 `entry.txt` 可通过 `weft check`）。

每条 `import` 声明指定一个相对路径以及目标模块中由花括号包裹的非空 `pub style` 名称列表：

- 每个导入路径都必须带有小写 `.wf` 扩展名（`import "a.WF"` 报 `module.import`）。
- 路径相对于发起导入的文件解析，`/` 和 `\` 均作为路径分隔符。
- `.` 和空路径段会被忽略。`..` 向上回退一级目录，但不能越出项目根目录（`./sub/../a.wf` 可解析，而入口目录中的 `../a.wf` 报 `module.import`）。
- 目标文件的规范路径必须留在项目根目录内，包括经由符号链接和联结指向的目标。
- 只有 `pub style` 定义可以被导入。导入的名称在当前模块中作为本地绑定生效，不会再次导出。
- 空导入列表（`{}`）是语法错误。

路径规则、可移植性限制与可见性细则见[模块解析](rfcs/0002-wf-style-and-modules.md#module-resolution)。

跨文件导入样式的完整双文件工程见 [examples/counter/](../examples/counter/)。

### 入口组件与命名空间

`weft run`、`weft dev` 和 `weft snapshot` 执行入口文件中声明的第一个组件。入口文件或导入文件中的其他组件仍会接受编译器语义检查，但不会被渲染。组件组合规划于 M3a。

`weft check` 接受不含任何组件的文件（例如纯样式模块）。使用 `weft run` 运行无组件文件会输出 ``error: no component found in `PATH` `` 并以退出码 1 结束；`weft snapshot` 会报告 `snapshot.component`。

同一文件内的组件名必须唯一，重复声明报 `name.duplicate`。组件名与字段名分属不同命名空间，因此字段可以与所属组件同名。

## 五、字段与类型

组件可以声明 `prop`、`state` 和 `derived` 字段。`prop` 与 `state` 保存值；`derived` 根据其他字段计算得出。同一组件内的字段名必须唯一（`name.duplicate`）。

支持的类型包括：

- `int`：有符号 64 位整数；
- `float`：64 位 IEEE 浮点数；
- `string`：UTF-8 字符串；
- `bool`：布尔值（`true` 或 `false`）。

其余类型标注均报 `type.unknown`。

当字段带有初始化表达式时，类型标注可省略，此时由初始化表达式推导类型。既无类型标注又无初始化表达式的 `prop` 或 `state` 报 `field.initializer`。`derived` 字段必须提供初始化表达式，否则报 `field.initializer`。

带有类型标注但省略初始化表达式的 `prop` 或 `state` 使用默认值：`int` 为 `0`，`float` 为 `0.0`，`string` 为 `""`，`bool` 为 `false`。由于向子组件传递 `prop` 的能力规划于 M3a，`prop` 当前表现为常量。

唯一的隐式类型转换是 `int` 到 `float`，适用于字段初始化表达式、派生表达式和动作赋值。其他类型不匹配均报 `type.mismatch`（例如 `state x: int = 1.5`）。

下面的示例展示了默认值、类型推导和 `int` 到 `float` 的隐式转换（`weft check` 通过）：

<!-- check: ok -->
```weft
component Fields {
    prop title: string
    state count = 0
    state scale: float = 2
    derived scaled = count * scale
    view { Text("{title} {scaled}") }
}
```

### 初始化顺序与派生依赖

`prop` 或 `state` 的初始化表达式只能读取同一组件中声明在它之前的 `prop` 和 `state` 字段。读取声明在后的字段或任意 `derived` 字段都会报 `name.undefined`。

下面的示例中，`total` 在 `base` 声明之前读取了 `base`，产生 `name.undefined`：

<!-- check: name.undefined -->
```weft
component Order {
    state total: int = base * 2
    state base: int = 1
    view { Text("{total}") }
}
```

`derived` 字段可以读取组件中的任意字段，不受声明顺序限制。编译器会按依赖关系对 `derived` 字段做拓扑排序。

下面的示例中，`label` 和 `total` 引用了声明在后的字段（`weft check` 通过）：

<!-- check: ok -->
```weft
component Forward {
    derived label: string = "Total: {total}"
    derived total: int = count * 2
    state count: int = 1
    view { Text(label) }
}
```

`derived` 字段之间的依赖环（包括自引用）会为环中的每个字段各报一条 `reactive.cycle`。下面的示例中，`a` 和 `b` 构成二元环，产生两条 `reactive.cycle` 诊断：

<!-- check: reactive.cycle reactive.cycle -->
```weft
component Cycle {
    derived a: int = b + 1
    derived b: int = a + 1
    view { Text("{a}") }
}
```

在运行时，`weft-engine` 基于静态依赖对派生字段做 memo 缓存。长静态派生链通过迭代方式拉取而非递归求值（例如包含 600 个派生字段的链可正常求值）。

## 六、表达式

### 算术运算与显示格式

二元运算符 `+`、`-`、`*` 和 `/` 仅接受 `int` 或 `float` 操作数。只要任一操作数为 `float`，结果类型为 `float`；否则为 `int`。使用 `string` 或 `bool` 操作数报 `type.mismatch`（字符串 `+` 拼接尚未排期）。

整数算术在 `i64` 边界处饱和，整数除法向零截断（`7 / 2` 为 `3`，`0 - 7 / 2` 为 `-3`，`9223372036854775807 + 1` 为 `9223372036854775807`）。整数除以零返回求值错误。

浮点数除以 `0.0` 返回求值错误。非有限浮点结果返回求值错误（`floating-point arithmetic overflow`）。

隐式 `int` 到 `float` 转换发生在整数运算完成之后，因此 `state c: float = 7 / 2` 的结果是 `3`，而 `7.0 / 2` 的结果是 `3.5`。

下面的示例展示了整数截断、饱和与类型转换时机（`weft check` 通过）：

<!-- check: ok -->
```weft
component Numbers {
    state a: int = 7 / 2
    state b: int = 0 - 7 / 2
    state c: float = 7 / 2
    state d: float = 7.0 / 2
    state big: int = 9223372036854775807 + 1
    view { Text("{a} {b} {c} {d} {big}") }
}
```

下面的示例对字符串使用 `+`，产生 `type.mismatch`：

<!-- check: type.mismatch -->
```weft
component Concat {
    state first: string = "a"
    derived both: string = first + "b"
    view { Text(both) }
}
```

### 零除数处理

在类型正确的数值表达式中，除以字面量 `0` 或 `0.0` 在检查阶段即报 `number.division_by_zero`：

<!-- check: number.division_by_zero -->
```weft
component Divide {
    state n: int = 10
    derived half: int = n / 0
    view { Text("{half}") }
}
```

当除数为字段或非尺寸参数中的非常量字面量表达式时，文件可通过 `weft check`，并在求值时失败：

<!-- check: ok -->
```weft
component LateDivide {
    state n: int = 10
    state zero: int = 0
    derived ratio: int = n / zero
    view { Text("{ratio}") }
}
```

零除数按出现位置分为四种情形：

- **字面量零。** 类型正确的数值表达式中出现字面量 `0` 或 `0.0` 作为除数时，检查阶段报 `number.division_by_zero`。
- **尺寸参数中的折叠零。** 在元素参数 `gap`、`padding`、`width`、`height` 和 `size` 中，编译器会折叠常量子表达式。若除数折叠为零（例如 `padding: n / (2 - 2)` 或 `size: n / (1.0 - 1.0)`），检查阶段即报 `style.value`，即使分子读取了字段，也即使后续修饰符覆盖了该参数（例如 `Column(padding: 1 / (2 - 2)).padding(4)`）。
- **其余位置的计算零。** 其他位置的计算零除数可通过 `weft check`，并在求值阶段报错。这涵盖 `prop`/`state`/`derived` 初始化表达式、标签、动作，以及除数读取字段的尺寸参数（例如 `z` 为 `0` 时的 `padding: 4 / z`）。在 `weft run` 中，失败的 `state` 初始化表达式（如 `1 / (2 - 2)`）会在打开窗口前以 `runtime error: integer division by zero` 终止。在 `weft snapshot` 中，`Text(1 / (2 - 2))` 和 `padding: 4 / z` 报 `snapshot.frame`，上方的 `LateDivide` 示例报 ``snapshot.frame: derived field `ratio` failed: integer division by zero``。
- **被覆盖的响应式参数不会求值。** 对于 `Column(padding: 4 / z).padding(4)`，`weft snapshot` 可正常成功，因为 `weft-engine` 仅求值最终生效的样式绑定（第九节）。

这一检查期与求值期的分界已在 `crates/weft-engine/src/baseline_tests.rs` 中表征，在 M2.5 中保持不变。

### 动作上下文与值显示格式

动作块在文法中属于 `primary` 表达式，但仅允许作为 `on_click` 的值；出现在其他位置会报 `action.context`。

值在标签或字符串模板中显示时遵循以下格式：

- `int` 按十进制输出。
- `float` 采用 Rust 默认的 `f64` `Display` 格式，不使用科学计数法：`1.0` 输出为 `1`，`0.1 + 0.2` 输出为 `0.30000000000000004`，`1000000000000000000000.0` 输出为 `1000000000000000000000`，`0.0000001` 输出为 `0.0000001`。
- `bool` 输出为 `true` 或 `false`。

## 七、字符串模板

在字符串字面量中，`{` 开启一个占位符并延伸至下一个 `}`。若花括号之间的文本在去除首尾空白后匹配 ASCII 标识符形态（`[A-Za-z_][A-Za-z0-9_]*`，包含保留字拼写），则被视为占位符名称。花括号内允许空白，例如 `{ count }`。占位符会插入该字段的当前值；任意类型的字段都可插值，整个模板表达式的结果类型为 `string`。

若占位符名称不对应组件中的已声明字段，则报 `name.undefined`。由于保留字也符合标识符拼写，`{true}` 和 `{view}` 同样会报 `name.undefined`。

其余花括号内容按字面文本保留，例如 `{}`、`{1}` 和 `{count + 1}`。未闭合的 `{` 会令剩余字符串按字面保留。

反斜杠不会阻止插值：`"\{count}"` 依然会插入 `count` 的值。当 `name` 是已声明字段时，当前没有转义语法可写出字面量 `{name}`（尚未排期）。

下面的示例展示了合法占位符、内部空白以及保留为字面文本的花括号序列（`weft check` 通过）：

<!-- check: ok -->
```weft
component Templates {
    state count: int = 3
    view {
        Column {
            Text("Count: {count}")
            Text("Spaces are allowed: { count }")
            Text("Kept as text: {} {1} {count + 1}")
        }
    }
}
```

下面的示例在占位符中引用了未声明字段，产生 `name.undefined`：

<!-- check: name.undefined -->
```weft
component Missing {
    view { Text("Hello, {name}") }
}
```

## 八、视图与元素

### `view` 块

每个组件都必须包含 `view` 块，缺失时报 `view.missing`。存在且格式正确的合并 `view` 若不含任何根元素，则报 `view.empty`。`view` 中可以放置多个根元素，它们在窗口内垂直堆叠并居中显示。

下面的组件缺少 `view` 块，产生 `view.missing`：

<!-- check: view.missing -->
```weft
component NoView {
    state count: int = 0
}
```

下面的组件在 `view` 块中声明了两个根元素（`weft check` 通过）：

<!-- check: ok -->
```weft
component TwoRoots {
    view {
        Text("First")
        Text("Second")
    }
}
```

### 内置元素与参数

`weft_compiler::BUILTIN_ELEMENTS` 是内置元素注册表的单一事实来源，`weft_compiler::SUPPORTED_ELEMENTS` 列出其名称。未知元素标签报 `element.unknown`。

| 元素 | 位置参数 | 命名参数 | 子元素 |
| --- | --- | --- | --- |
| `Column` | 无 | `gap`、`padding`、`align`、`width`、`height` | 允许 |
| `Row` | 无 | `gap`、`padding`、`align`、`width`、`height` | 允许 |
| `Text` | 恰好 1 个（标签） | `size`、`weight` | 不允许 |
| `Button` | 恰好 1 个（标签） | `on_click` | 不允许 |

参数校验遵循以下规则：

- 位置参数数量不正确报 `element.arity`。
- `Text` 或 `Button` 带有子元素块报 `element.children`。
- 同一命名参数重复传入报 `argument.duplicate`。
- 在已知元素上传入该元素不支持的命名参数（包括任何元素都不使用的名称）报 `argument.unsupported`。
- `argument.unknown` 仅在未知元素上传入任何元素都不使用的参数名时报告。内置元素识别的参数名集合为 `align`、`weight`、`gap`、`padding`、`width`、`height`、`size` 和 `on_click`。
- 位置参数与命名参数可以按任意顺序书写。
- `Text` 与 `Button` 的标签可为任意类型，非字符串值采用第六节的显示格式。
- 数值参数（`gap`、`padding`、`width`、`height`、`size`）接受任意 `int` 或 `float` 表达式，并可读取字段。非数值表达式报 `type.mismatch`。折叠为常量的值会在检查阶段按第九节的范围规则校验并报 `style.value`，包括折叠零除数（第六节）。读取字段的表达式在构帧时校验范围。
- 枚举参数使用裸名称：`align` 接受 `start`、`center`、`end` 或 `stretch`；`weight` 接受 `regular`、`medium` 或 `bold`。传入字符串或其他值报 `argument.enum`。
- `on_click` 接受动作块（第十节）。

下面的示例展示了全部四个元素及布局、响应式尺寸、枚举与动作参数（`weft check` 通过）：

<!-- check: ok -->
```weft
component Layout {
    state width: int = 160
    view {
        Column(gap: 8, padding: 16, align: stretch, width: width * 2) {
            Row(gap: 4, align: center) {
                Text("Name", size: 14, weight: medium)
                Text("Value", weight: bold)
            }
            Button("Wider", on_click: { width = width + 20 })
        }
    }
}
```

下面的示例向 `Text` 传入了 `gap`，产生 `argument.unsupported`：

<!-- check: argument.unsupported -->
```weft
component WrongArgument {
    view { Text("Hi", gap: 4) }
}
```

下面的示例向 `align` 传入了带引号的字符串而非裸名称，产生 `argument.enum`：

<!-- check: argument.enum -->
```weft
component WrongEnum {
    view { Column(align: "center") { Text("Hi") } }
}
```

下面的示例给 `Button` 添加了子元素块，产生 `element.children`：

<!-- check: element.children -->
```weft
component LeafChildren {
    view { Button("Hi") { Text("inner") } }
}
```

### 默认值与节点路径

未指定的视觉属性采用以下默认值：

- `gap`：10 逻辑像素。
- 主轴：子元素沿主轴居中对齐。
- `align`：`start`。
- 字号：16 逻辑像素；字重：`regular`。
- 内边距：`Button` 为 8 逻辑像素，其余元素为 0 逻辑像素。
- 未设置颜色时使用渲染器的中性默认值；可通过 `weft snapshot --node PATH` 查看实际生效值。视觉默认值将在 M3b 的主题令牌 RFC 中统一收归管理。

快照节点路径（如 `view[0].3.2`）依次表示从零开始的根元素下标和源码顺序的子节点下标。

## 九、样式与修饰符

### 样式定义与属性

`style name { property: value ... }` 声明模块私有样式，`pub style` 使样式可被其他文件导入。属性值可以是单个字面量或带括号的元组，例如 `border: (1, #334155)`。

元素后的前置修饰符 `.property(literal, ...)` 应用单个属性。元素上的 `.use(name)` 与样式块中的 `use: name` 应用整组命名样式。

样式条目和修饰符参数只能是字面量或样式名，不能是组件表达式。若需要响应式尺寸，请使用元素命名参数（例如 `padding: pad`）。

| 属性 | 值 | 适用元素 |
| --- | --- | --- |
| `padding`、`padding_x`、`padding_y`、`width`、`height`、`radius` | 数字 | 所有元素 |
| `bg` | 颜色 | 所有元素 |
| `border` | `(width, color)` | 所有元素 |
| `hover_bg` | 颜色 | `Button` |
| `size` | 数字 | `Text`、`Button` |
| `color` | 颜色 | `Text`、`Button` |
| `bold` | 布尔值；修饰符 `.bold()` 不带参数 | `Text`、`Button` |
| `use` | 样式名 | 遵循其所包含属性的适用范围 |

### 取值范围、优先级与诊断

尺寸、内边距、圆角半径和边框宽度必须为有限数，且位于 `[0, 1,000,000]` 逻辑像素区间内。字号必须为有限数，转换为 `f32` 后大于 `0`，且不超过 `10,000` 逻辑像素。超出范围会报 `style.value`，包括未被使用的样式定义。

元素以自身命名参数作为起点。样式条目、修饰符与多次 `use` 按源码顺序生效，同一属性以最后一次写入为准。`use` 会在书写位置叠加目标样式中已声明的属性。`padding` 同时写入水平和垂直内边距（`padding_x` 与 `padding_y`）。编译器会校验每一处参数与样式值（即使被后续写入覆盖）；`weft-engine` 构帧时仅求值最终生效的样式绑定。

其余样式错误包括：`style.target`（元素不支持该属性）、`style.unknown_property`（未知属性或修饰符）、`style.signature`（参数个数或值类型错误）、`style.unknown_reference`（引用当前文件不可见的样式）、`style.cycle`（循环 `use` 继承）以及 `style.duplicate`（重复的样式定义或导入绑定）。

完整样式规则、拍平步骤与颜色通道语义见 [RFC 0002](rfcs/0002-wf-style-and-modules.md)。

下面的示例定义了私有和公开样式，演示 `use:` 继承与元素上的链式修饰符（`weft check` 通过）：

<!-- check: ok -->
```weft
style card {
    padding: 24
    bg: #1e293b
    radius: 12
    border: (1, #334155)
}

pub style accent {
    use: card
    bg: #0ea5e9
}

component Styled {
    view {
        Column.use(card) {
            Text("Title").size(20).bold().color(#f8fafc)
            Button("Go").use(accent).padding_x(16).hover_bg(#38bdf8)
        }
    }
}
```

下面的示例在 `Text` 上使用了 `hover_bg`，产生 `style.target`：

<!-- check: style.target -->
```weft
component HoverText {
    view { Text("Hi").hover_bg(#ffffff) }
}
```

下面的示例使用了负的内边距值，产生 `style.value`：

<!-- check: style.value -->
```weft
style negative { padding: -4 }

component Range {
    view { Column.use(negative) { Text("Hi") } }
}
```

下面的示例将组件字段传入 `.padding(...)`，产生 `style.signature`：

<!-- check: style.signature -->
```weft
component ModifierArgument {
    state pad: int = 4
    view { Column.padding(pad) { Text("Hi") } }
}
```

## 十、动作

按钮点击处理使用内联动作块：`on_click: { target = expression, ... }`。赋值语句之间的逗号可选，也允许空动作块 `{}`。

每个赋值目标必须是 `state` 字段。向 `prop` 或 `derived` 赋值报 `action.immutable`，向未知名称赋值报 `name.undefined`。右侧表达式遵循第五节的 `int` 到 `float` 隐式转换规则，其他类型不匹配报 `type.mismatch`。向 `on_click` 传入非动作块表达式报 `action.context`。

动作块内的语句在单个响应式批处理（batch）中按源码顺序执行，每条赋值都会在下一条语句求值之前生效。若某条语句在求值时失败（例如除以零），此前已执行的赋值保持生效，后续语句不再运行；运行中的窗口会向标准错误输出 `action error: ...` 并继续响应交互。

下面的示例按顺序更新两个状态字段，`total` 读取更新后的 `count`（`weft check` 通过）：

<!-- check: ok -->
```weft
component Actions {
    state count: int = 0
    state total: float = 0
    view {
        Button("Add", on_click: { count = count + 1, total = total + count })
    }
}
```

下面的示例尝试给 `derived` 字段赋值，产生 `action.immutable`：

<!-- check: action.immutable -->
```weft
component Immutable {
    state count: int = 0
    derived doubled: int = count * 2
    view { Button("Set", on_click: { doubled = 4 }) }
}
```

下面的示例向 `on_click` 传入了算术表达式而非动作块，产生 `action.context`：

<!-- check: action.context -->
```weft
component NotAnAction {
    state count: int = 0
    view { Button("Add", on_click: count + 1) }
}
```

## 十一、诊断

### 文本与 JSON 输出

`weft check` 为每条诊断输出一行以换行符结尾的记录，格式为 `<path>:<line>:<col>: error[<code>]: <message>`。存在任意诊断时退出码为 1；否则输出一行 `ok:` 并以退出码 0 结束。

行号与列号均从 1 开始，列号按 Unicode 标量值计数。`\r\n` 和单独的 `\r` 各计为一次换行。`<path>` 对入口文件为命令行输入的原样路径；对依赖文件则为入口参数的父目录与相对项目根路径按平台原生分隔符拼接的结果。诊断消息与显示路径均不做转义，因此消息中可能包含源码里的原始控制字符（例如 `syntax.character` 消息中的 ESC 字节）。路径经 `Path::display()` 格式化，对非 Unicode 路径可能有损。导入诊断会对导入路径加引号并转义（`cannot import "..."`）。

将第五节中的 `Order` 示例保存为 `order.wf` 后运行检查，输出如下：

```text
order.wf:2:24: error[name.undefined]: undefined identifier `base`
```

如果入口文件无法读取、超过 1 MiB 或不是合法 UTF-8，文本命令会输出 ``error: failed to read `PATH`: ...`` 并退出 1；JSON 输出则报告 `io.entry`。

JSON 输出（来自 `weft check --format json` 与 `weft snapshot`）遵循[机器可读调试输出](architecture.zh-CN.md#机器可读调试输出)中的模式。

### 错误恢复与各命令要求

错误恢复在可能的情况下保留相互独立的诊断：

- 每个保留下来的 `InvalidChar` 记号都会报告 `syntax.character`。但对跨行未闭合导入路径的恢复可能丢弃临时记号及其诊断（例如未闭合导入路径续行上的 `@` 只会报告 `syntax.import_path`）。
- 当表达式解析器消费了非法字符或非法数字字面量时，可以生成错误表达式节点；编译器会抑制该节点上的类型、常量与枚举诊断。
- 列表前瞻可能跳过非法字符：`Text(@)` 会丢失其标签并额外报 `element.arity`，而 `Text("x", @size: 16)` 保留了两个参数且仅报 `syntax.character`。
- 外层表达式或独立错误仍可能报告诊断：`align: @` 仅报 `syntax.character`，而 `align: 1 + @` 还会报告 `argument.enum`。
- 恢复可以在同一组件内继续推进，因此后续字段和元素仍会被校验。

各个命令对分析结果的要求不同：

- `weft check` 分析整个可达模块图并输出所有诊断。
- `weft ast` 仅读取指定文件，不解析导入也不执行语义校验。若文件无法读取则报入口 I/O 错误；否则向标准输出打印恢复后的语法树。若存在语法诊断，同时输出这些诊断并以退出码 1 结束；否则即使 `weft check` 会报语义错误，也以退出码 0 结束。
- `weft ir`、`weft run`、`weft dev` 和 `weft snapshot` 均要求整个可达模块图无错误。一旦存在任意诊断，`weft ir` 以空标准输出退出 1；`weft run` 与启动阶段的 `weft dev` 输出诊断并退出 1（启动后，`weft dev` 在保存无效文件时保持当前版本继续运行）；`weft snapshot` 以 JSON 输出诊断并退出 1。
- `weft-lsp` 分析宿主针对部分分析结果返回诊断和补全。用于检查项目中某个选定依赖的 `analyze_module` 不产出可执行程序。

### 诊断码列表

| 诊断码 | 含义 |
| --- | --- |
| `syntax.character` | 不能作为词法记号开头的字符，例如记号开头的非 ASCII 字母 |
| `syntax.color` | `#` 后连续的字母数字与 `_` 序列不是恰好 3、6 或 8 位十六进制数字 |
| `syntax.depth` | 嵌套深度或表达式高度超过解析器上限（64） |
| `syntax.expected` | 解析器期望其他记号，包括在组件或视图内部开启了新声明 |
| `syntax.import_path` | 未在同行闭合的导入路径 |
| `syntax.number` | 超出有符号 64 位范围的整数，或无法转换为有限值的浮点数 |
| `syntax.string` | 未闭合的字符串 |
| `module.import` | 导入无法解析或读取：非法、不可移植或越界路径，文件缺失或非常规文件，非 UTF-8 文件，或超出单文件、单次分析、文件数或路径深度上限 |
| `module.limit` | 超出导入子句上限或共享依赖路径上的深度上限，或单缓冲分析输入超过 1 MiB |
| `module.cycle` | 循环导入，包括自导入 |
| `module.private` | 尝试导入非 `pub` 样式 |
| `module.missing_export` | 目标文件中未声明该导入样式名 |
| `module.resolver` | 在未提供文件解析器的单缓冲分析中出现了已解析的导入声明 |
| `style.cycle` | 循环 `use` 继承 |
| `style.duplicate` | 重复的样式定义或导入名称 |
| `style.signature` | 属性或修饰符的值数量或值类别不正确 |
| `style.target` | 目标元素不支持该样式属性 |
| `style.unknown_property` | 未知的样式属性或修饰符 |
| `style.unknown_reference` | `use` 引用了当前文件不可见的样式 |
| `style.value` | 样式值或折叠后的数值参数超出范围，或在折叠数值参数时发生算术错误（例如零除数，即使分子读取了字段） |
| `name.duplicate` | 同一文件中组件重名，或同一组件中字段重名 |
| `name.undefined` | 表达式、模板占位符或赋值目标中的未定义名称 |
| `type.unknown` | 除 `int`、`float`、`string`、`bool` 之外的字段类型 |
| `type.mismatch` | 操作数、初始化表达式、参数或赋值的类型不匹配 |
| `field.initializer` | 既无类型又无初始化表达式的 `prop`/`state`，或缺少初始化表达式的 `derived` |
| `reactive.cycle` | 相互依赖的派生字段（环中每个字段各报一条） |
| `number.division_by_zero` | 数值表达式中除以字面量 `0` 或 `0.0` |
| `view.missing` | 组件缺少 `view` 块 |
| `view.empty` | 存在且格式正确的合并 `view` 中没有根元素 |
| `element.unknown` | 除 `Column`、`Row`、`Text`、`Button` 之外的元素 |
| `element.arity` | 位置参数数量不正确 |
| `element.children` | `Text` 或 `Button` 包含子元素 |
| `argument.duplicate` | 命名参数重复传入 |
| `argument.unsupported` | 已知元素不支持该命名参数 |
| `argument.unknown` | 在未知元素上传入了任何元素都不使用的参数名 |
| `argument.enum` | `align` 或 `weight` 的值不在允许的名称集合中 |
| `action.context` | 动作块出现在 `on_click` 之外，或 `on_click` 的值不是动作块 |
| `action.immutable` | 尝试向 `prop` 或 `derived` 字段赋值 |
| `internal.lowering` | 不应发生的编译器内部错误，请向维护者报告 |
| `io.entry` | 仅 JSON 输出：入口文件无法读取、超过 1 MiB 或不是 UTF-8 |
| `snapshot.component` | 入口文件中没有组件（`snapshot`） |
| `snapshot.node` | 格式合法的 `--node` 路径未命中任何节点（`snapshot`）；路径格式非法属于用法错误 |
| `snapshot.frame` | 构建快照帧时求值、布局或帧预算失败 |

### `run` 与 `dev` 的运行时消息

- **`weft run` 的致命错误**输出一行 `runtime error: ...` 并退出 1。包括窗口、GPU 或文本引擎启动失败，打开窗口前的字段初始化失败（如 `runtime error: integer division by zero`），首帧求值失败（`initial frame evaluation failed: ...`），以及任意时刻的呈现错误（`render error: ...`）。
- **后续帧失败。** 在成功提交过一帧之后，若后续构帧失败，会向标准错误输出 `frame evaluation error: ...`，同时保持最后提交的帧及其命中区域继续有效。在 DPI 变化尚未由新渲染帧提交前，点击交互会暂时挂起。
- **动作错误。** 动作求值失败输出 `action error: ...`，并保留此前已生效的赋值。
- **`weft dev`。** 启动阶段的源码错误会输出文件诊断并退出 1；启动或首帧致命错误输出 `error: ...` 并退出 1。启动后，保存有源码错误的文件会输出文本诊断；入口 I/O 失败输出 ``error: failed to read `PATH`: ...``；依赖 I/O 失败以 `module.import` 文件诊断输出；状态迁移或候选首帧失败输出 `reload failed: ...`。被拒绝的热重载不会替换当前生效版本。
- **转义。** `runtime error:` 行和 `weft dev` 的 `error:` 行仅转义 CR 和 LF。引擎输出的 `frame evaluation error:`、`action error:` 与 `reload failed:` 行原样输出、不做转义。

## 十二、限制

| 领域 | 限制项 | 数值 |
| --- | --- | --- |
| 解析器 | 嵌套与表达式深度 | `parse()` 为 64；`parse_with_max_depth` 钳制在 `1..=256` |
| 模块 | 单个可接受文件字节数 | 1 MiB |
| 模块 | 单次分析读取总字节数 | 8 MiB |
| 模块 | 单次分析模块标识数 | 128 |
| 模块 | 单条依赖路径上的文件数（含入口） | 64 |
| 模块 | 单次分析处理的导入子句数 | 4,096 |
| 模块 | 单个导入路径字节数 | 1,024 |
| 样式值 | 尺寸、内边距、圆角、边框宽度 | 有限数，`0..=1,000,000` 逻辑像素 |
| 样式值 | 字号 | 有限数，转为 `f32` 后 `> 0`，`<= 10,000` 逻辑像素 |
| 字符串 | 单个求值后的字面量或构造模板 | 1 MiB UTF-8 字节 |
| 字符串 | 单个组件实例保留的字符串总量 | 4 MiB |
| 帧 | 单帧标签文本总量 | 512 KiB |

完整预算、实施位置与威胁模型假设见[资源预算](threat-model.zh-CN.md#五资源预算)。

## 十三、尚未实现

- **规划于 M3a**：比较、逻辑与一元运算符；`if`/`else`；带键 `for`；带 `prop` 传递与插槽的组件组合；`context` 与生命周期钩子；`list`、`record`、`option` 与回调类型。
- **规划于 M3b**：`TextInput`、`ScrollView`、焦点与键盘激活、主题令牌，以及配合宽度感知文本测量的弹性伸展/收缩。
- **尚未排期**：块注释、指数形式与前导小数点浮点字面量、字符串 `+` 运算符，以及字面量 `{name}` 的转义语法。
- **已知缺口**（当前行为，并非设计特性）：
  - 同一组件内的多个 `view` 块会被接受，其根元素会被拼接在一起；
  - `\{` 不会阻止模板插值；
  - 计算得到的零除数仅在求值时报错，而尺寸参数中折叠得到的零除数在检查阶段即报 `style.value`。
