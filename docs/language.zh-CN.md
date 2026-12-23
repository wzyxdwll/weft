# Weft 语言参考

[English](language.md) | **简体中文**

本文档描述当前已实现的 `.wf` 语言：M0–M3c 以及 M4 的第一和第三个工作包，包含 [RFC 0004](rfcs/0004-expression-operators.md) 引入的 M3a 表达式运算符、[RFC 0006](rfcs/0006-data-types-and-host-contract.md) 引入的类型语法、记录、列表、回调、M3b `option<T>` 可选值与 M3c 宿主事件、[RFC 0007](rfcs/0007-components-and-control-flow.md) 引入的 M3a 组件调用、响应式 `prop`、回调绑定、插槽、控制流、上下文与生命周期钩子、[RFC 0008](rfcs/0008-theme-tokens.md) 引入的 M3b 主题令牌与响应式主题成员、[RFC 0009](rfcs/0009-flex-sizing-and-text-measurement.md) 引入的 M3b 弹性尺寸与宽度感知文本测量、[RFC 0010](rfcs/0010-embedding-api-and-host-bridge.md) 引入的 M3c 实验性 `weft-host` 嵌入 API 与宿主桥接，以及 [RFC 0011](rfcs/0011-focus-keyboard-textinput-scrollview.md) 引入的 M3c 焦点、键盘激活、`TextInput` 与 `ScrollView` 特性。这两个 M4 工作包新增 [RFC 0012](rfcs/0012-conditional-expressions.md) 引入的条件表达式与条件样式，以及 [RFC 0014](rfcs/0014-static-visual-effects.md) 引入的静态视觉效果。规划中的能力列于[尚未实现](#十三尚未实现)及[路线图](../ROADMAP.zh-CN.md)。文档中的每个 `.wf` 示例均由 `crates/weft-compiler/tests/language_reference.rs` 针对编译器自动校验。

## 一、状态与范围

当前实现的 `.wf` 语言（M0–M3c 以及 M4 的第一和第三个工作包）支持文件级样式、主题、记录、上下文与 `pub component` 声明、跨文件样式、主题、记录、上下文与组件导入、带 `prop`/`state`/`derived`/`inject` 字段及 `provide` 成员、响应式 `theme = expr` 成员和 `on_mount`/`on_unmount` 生命周期钩子的组件声明、带命名 `prop` 参数、响应式 `prop` 传递、回调绑定及默认/命名/转发插槽的组件调用、`if`/`else`（含 `if some(x) = expr` 模式分支）和带键 `for` 控制流、响应式上下文以及生命周期钩子（组件、插槽、控制流、上下文与生命周期钩子见 [RFC 0007](rfcs/0007-components-and-control-flow.md)）、包含列表、`option<T>`、`theme`、记录与回调（`action`）类型的类型语法、记录值、列表值与可选值及其操作、带类型化参数列表的动作块、回调调用语句以及回调转发（类型、记录、列表、可选值、回调与宿主事件见 [RFC 0006](rfcs/0006-data-types-and-host-contract.md) 与 [RFC 0010](rfcs/0010-embedding-api-and-host-bridge.md)）、算术、比较、逻辑与一元表达式（运算符见 [RFC 0004](rfcs/0004-expression-operators.md)）、条件表达式与条件 `.use(...)` 修饰符（[RFC 0012](rfcs/0012-conditional-expressions.md)）、静态[视觉效果](#视觉效果)（[RFC 0014](rfcs/0014-static-visual-effects.md)）、字符串模板、六个内置视图元素（`Column`、`Row`、`Text`、`Button`、`TextInput`、`ScrollView`）、含六项弹性尺寸属性（`grow`、`shrink`、`min_width`、`max_width`、`min_height`、`max_height`）的前置样式修饰符与单遍宽度感知文本测量（[RFC 0009](rfcs/0009-flex-sizing-and-text-measurement.md)）、主题令牌引用（`theme.TOKEN`）与活跃主题视觉默认值（[RFC 0008](rfcs/0008-theme-tokens.md)），以及焦点、键盘激活、受控单行 `TextInput`（含 `bind:` 语法糖与行内 IME preedit/commit）与垂直 `ScrollView`（含裁剪、滚轮滚动与滚入视口）（[RFC 0011](rfcs/0011-focus-keyboard-textinput-scrollview.md)）。编译器校验整个可达模块图，并在模块图无错误时将其降级为可执行程序。

本文档中的每个 `weft` 代码块都是完整且不含导入的 `.wf` 文件，由 `weft_compiler::analyze_source` 检查。每个代码块正上方的标记注释标明了期望结果：`ok`，或编译器按升序排列产出的诊断码列表。

M3c 之后规划的能力（包括富文本选区、剪贴板、撤销/重做、多行编辑、字素簇与完整双向文本编辑、覆盖预编辑区间的 IME 候选框定位、平滑滚动与滚动条、焦点树与快捷键、无障碍以及组件 `prop` 双向绑定）汇总于第十三节，并在[路线图](../ROADMAP.zh-CN.md)中跟踪。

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

保留字为 `component`、`prop`、`state`、`derived`、`view`、`if`、`else`、`for`、`in`、`true`、`false`、`none` 和 `some`，均不可用作名称。类型名 `int`、`float`、`string`、`bool`、`theme`、`list`、`option` 和 `action` 不是保留字：字段或样式可以用它们命名。

声明边界遵循上下文规则：

- 在文件顶层，`import`、`style`、`theme`、`record`、`context` 和 `pub` 会分发到对应的声明解析器，即使后续记号格式有误（`pub theme` 像 `pub style` 一样分发到主题声明解析器）。
- 在声明内部，后接引号路径的 `import`、`pub component`，以及 `style NAME {`、`record NAME {`、`pub style NAME {`、`pub record NAME {`、`theme NAME { NAME :`、`pub theme NAME { NAME :`、`context NAME :` 和 `pub context NAME :`，仍会开启新声明。解析器在这样的边界上拒绝将其作为普通名称，组件、视图、元素、插槽、控制流、主题和记录循环也会在此停止，从而提前结束外层结构并报 `syntax.expected`（例如 `view { style Row {} }` 会产生四条 `syntax.expected` 诊断）。对 `theme` 与 `pub theme` 要求首条 `NAME :` 条目可保证合法程序继续正常解析：当存在名为 `theme` 的上下文时，`inject theme` 后接 `on_mount { ... }` 仍是注入；名为 `theme` 的组件在 `Row { ... }` 前无参调用仍是调用；存在名为 `pub` 和 `theme` 的组件时，`pub theme Row { Text("ok") }` 仍是三次调用。因此，在未闭合的声明内部，不含条目或首条缺少 `:` 的主题不会被识别为新声明。
- `theme` 是上下文词而非保留字：在组件成员开头，`theme` 后接 `=` 开启主题成员（`theme = expr`）；在样式值中，`theme` 后接 `.` 开启令牌引用（`theme.NAME`）；在声明内部其余任何位置，`theme` 都是普通名称，因此命名为 `theme` 的字段、上下文、样式与循环变量名均保持有效。
- 在声明内部的其余位置，`import`、`pub`、`style`、`record` 和 `context` 均为普通名称。字段可以命名为 `style`、`theme`、`record`、`context`、`import` 或 `use`。
- `provide`、`inject`、`on_mount` 和 `on_unmount` 仅在组件成员开头被识别，在其余任何位置都是普通名称，因此字段、记录字段、循环变量名、回调参数和样式都可以命名为 `context`、`provide`、`inject`、`on_mount` 或 `on_unmount`。
- `use` 是样式属性名，不是保留字。
- `key` 是上下文关键字，仍可用作名称：只有在 `for` 节点的列表表达式紧后方时才被识别为键子句引导词；在其余任何位置（包括作为循环变量名、字段名，或在列表表达式与键表达式内部），`key` 都是普通标识符。
- 在视图节点位置，`slot` 总是开启插槽节点（`slot`、`slot(name)` 或 `slot(name) { ... }`）。在其他位置（例如作为字段名或 `prop` 名），`slot` 是普通标识符。

### 字面量与标点

- **整数**由 ASCII 十进制数字组成，数值必须落在有符号 64 位整数（`i64`）范围内，超出范围报 `syntax.number`。整数字面量不含正负号，也不含数字分隔符；负数是前置运算符 `-` 后接一个整数（第三节）。
- **浮点数**由一位或多位 ASCII 十进制数字、`.` 以及零位或多位 ASCII 十进制数字组成，因此 `1.` 是合法的浮点字面量。前导小数点形式（如 `.5`）和指数形式（如 `1e3`）不是浮点数：数字记号仅以 ASCII 数字开头，因此 `.5` 会被切分为 `.` 与 `5`，`1e3` 会被切分为 `1` 与名称 `e3`，并根据外层语法产生 `syntax.expected`。浮点字面量必须可转换为有限 `f64`，否则词法分析器报 `syntax.number`。
- **字符串**用双引号（`"..."`）包裹，可跨行书写。识别的转义序列为 `\n`、`\t`、`\"` 和 `\\`。其余转义字符均表示字符本身，例如 `\q` 的结果为 `q`。未闭合的字符串报 `syntax.string`。
- **导入路径**在名称 `import` 后紧跟 `"` 时启动，无论 `import` 出现在何处。导入路径不支持转义序列，且必须在同一行内闭合，否则报 `syntax.import_path`。
- **颜色**以 `#` 开头，随后连续吞入所有满足 `char::is_alphanumeric()` 的字符以及 `_`。该序列必须恰好为 3、6 或 8 位 ASCII 十六进制数字（不区分大小写），否则报 `syntax.color`（`#abcg` 和 `#abcé` 各自只报一条 `syntax.color`）。3 位数字会将每位十六进制数字重复一次，6 位表示不透明度为 255 的 RGB，8 位表示 RGBA；通道采用非预乘 sRGB。颜色仅可作为样式值，出现在表达式中会报语法错误。
- **标点**记号包括 `{`、`}`、`(`、`)`、`[`、`]`、`.`、`:`、`,`、`=`、`+`、`-`、`*`、`/`、`==`、`!=`、`!`、`<`、`<=`、`>`、`>=`、`&&`、`||` 和 `|`。词法分析器优先匹配双字符运算符，因此 `a<=b` 切分为 `a`、`<=`、`b`，`a=!b` 切分为 `a`、`=`、`!`、`b`。单独的 `&` 报 `syntax.character`。`|` 用于界定动作块的参数列表（第十节），`||` 在 `{` 之前也用作空参数列表。不存在 `>>`、`<<`、`&` 或二元 `|` 运算符：`a >> b` 会被切分为 `>` 与 `>`，类型 `list<list<int>>` 以两个 `>` 记号结尾。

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
file        = { import | style | record | context | theme | component } ;

import      = "import" import_path "{" name { "," name } [ "," ] "}" ;
style       = [ "pub" ] "style" name "{" { style_entry } "}" ;
style_entry = name ":" ( style_value | style_args ) ;
style_args  = "(" [ style_value { "," style_value } [ "," ] ] ")" ;
style_value = style_atom | gradient ;
style_atom  = [ "-" ] ( integer | float ) | color | boolean | name | token_ref ;
gradient    = name "(" [ style_atom { "," style_atom } [ "," ] ] ")" ;
token_ref   = "theme" "." name ;

theme       = [ "pub" ] "theme" name "{" { theme_entry } "}" ;
theme_entry = name ":" style_value ;

record       = [ "pub" ] "record" name "{" { record_field [ "," ] } "}" ;
record_field = name ":" type [ "=" expression ] ;

context     = [ "pub" ] "context" name ":" type [ "=" expression ] ;

component    = [ "pub" ] "component" name "{" { member } "}" ;
member       = field | view | provide | inject | hook | theme_member ;
field        = ( "prop" | "state" | "derived" ) name [ ":" type ] [ "=" expression ] ;
provide      = "provide" name "=" expression ;
inject       = "inject" name ;
hook         = ( "on_mount" | "on_unmount" ) action ;
theme_member = "theme" "=" expression ;
type        = "action" [ "(" [ type { "," type } [ "," ] ] ")" ]
            | name [ "<" type ">" ] ;
view        = "view" "{" { node } "}" ;
node        = slot_node | if_node | for_node | element ;
element     = name [ "(" [ argument { "," argument } [ "," ] ] ")" ]
              { modifier }
              [ "{" { node } "}" ] ;
modifier    = "." name style_args
            | "." "use" "(" if_style [ "," ] ")" ;
if_style    = "if" expression "{" name "}"
              { "else" "if" expression "{" name "}" }
              [ "else" "{" name "}" ] ;
if_node     = "if" ( "some" "(" name ")" "=" expression | expression ) "{" { node } "}"
              [ "else" ( if_node | "{" { node } "}" ) ] ;
for_node    = "for" name [ "," name ] "in" expression [ "key" expression ] "{" { node } "}" ;
slot_node   = "slot" [ "(" name ")" [ "{" { node } "}" ] ] ;
argument    = [ name ":" ] expression ;

expression  = or_expr ;
or_expr     = and_expr { "||" and_expr } ;
and_expr    = comparison { "&&" comparison } ;
comparison  = additive [ compare_op additive ] ;
compare_op  = "==" | "!=" | "<" | "<=" | ">" | ">=" ;
additive    = term { ( "+" | "-" ) term } ;
term        = unary { ( "*" | "/" ) unary } ;
unary       = { "-" | "!" } postfix ;
postfix     = primary { "." name [ call_args ] } ;
primary     = "none" | "some" "(" expression ")"
            | name [ call_args ] | integer | float | boolean | string
            | list | "(" expression ")" | action | if_expr ;
if_expr     = "if" expression "{" expression "}"
              { "else" "if" expression "{" expression "}" }
              "else" "{" expression "}" ;
call_args   = "(" [ call_arg { "," call_arg } [ "," ] ] ")" ;
call_arg    = [ name ":" ] expression ;
list        = "[" [ expression { "," expression } [ "," ] ] "]" ;
action      = [ "|" [ name { "," name } [ "," ] ] "|" | "||" ]
              "{" { statement [ "," ] } "}" ;
statement   = name "=" expression
            | name call_args ;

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
- **渐变值。** 语法允许在任何样式值出现的位置写 `gradient`，解析器接受任意名称。编译器只接受 `linear` 与 `radial`，且仅限 `bg` 与 `hover_bg`：出现在其他位置（如 `color`、`border`、`shadow` 或主题条目）的调用产生 `style.signature`。调用内再嵌套调用产生 `syntax.expected`。参见[视觉效果](#视觉效果)。
- **声明边界。** 在文件顶层，`import`、`style`、`theme`、`record`、`context` 和 `pub` 开启新声明。在声明内部，引号路径之前的 `import`、`pub component`，以及 `style NAME {`、`record NAME {`、`pub style NAME {`、`pub record NAME {`、`theme NAME { NAME :`、`pub theme NAME { NAME :`、`context NAME :` 和 `pub context NAME :`，仍会开启新声明。其他产生式中的 `name` 不会以此类序列开头，因此 `view { style Row {} }` 会被解析为未闭合的 `view` 后接 `style` 声明，而不是两个元素，并报告 `syntax.expected`。`provide`、`inject`、`on_mount` 和 `on_unmount` 仅在组件 `member` 开头被识别，`theme =` 在 `member` 开头开启 `theme_member`，`theme .` 在 `style_value` 中开启 `token_ref`，在其余位置均保持为普通名称。
- **插槽节点。** 在 `node` 位置，`slot` 总是开启 `slot_node` 而不作为 `element`：裸 `slot` 是默认插槽出口，`slot(name)` 是命名插槽出口，`slot(name) { ... }` 为 `name` 提供内容。书写 `slot { ... }` 会报 `syntax.expected`。
- **控制流。** 在 `if` 之后，由 `some`、`(`、`name`、`)`、`=` 五个记号组成的序列开启可选值模式分支；其他任何 `some(` 都开启普通表达式（因此 `if some(1) == o { ... }` 解析为比较表达式）。`key` 仅在 `for_node` 的列表表达式之后被识别，在其余位置都是普通 `name`。在期望 `if` 条件、模式操作数、`for` 列表表达式或 `for` 键表达式的位置，前置 `{` 会开启主体块而非动作块，并在该处为缺失的表达式报 `syntax.expected`。
- **头部中的条件表达式。** 在上述头部位置，以及 `if_expr` 与 `if_style` 的条件中，`if_expr` 必须位于圆括号、方括号或参数列表之内，例如 `if (if a { b } else { c }) { ... }`。否则解析器在内层 `if` 处报一次 `syntax.expected`。`if_expr` 没有 `some(x) =` 模式分支。
- **产生式未体现的词法规则。**
  - 紧跟在名称 `import` 之后的 `"` 会启动 `import_path`。
  - `color` 会吞入 `#` 之后连续的 `char::is_alphanumeric()` 字符及 `_`。
  - `comment` 仅在 LF 或文件末尾结束。
  - `float` 必须可转换为有限 `f64`。
  - 结束类型参数的 `>` 可能是 `>=` 记号的第一个字符，例如 `state xs: list<int>= []`。解析器会把该记号拆分为 `>` 和 `=`。
- **范围。** 该文法仅描述可正常解析的语法，不包含错误恢复行为。语法之上的语义规则见第四节至第十节。
- **优先级。** 从高到低依次为：字段访问 `.name` 和方法调用 `.name(...)`；前置 `-` 和 `!`；`*` 和 `/`；`+` 和 `-`；比较运算符 `==`、`!=`、`<`、`<=`、`>`、`>=`；`&&`；`||`。算术运算符、`&&` 和 `||` 均为左结合。前置运算符自右向左嵌套，因此 `- - a` 即 `-(-a)`。例如，`-p.x` 等价于 `-(p.x)`，`-a * b` 等价于 `(-a) * b`，`a + 1 < b * 2` 等价于 `(a + 1) < (b * 2)`，`a || b && c` 等价于 `a || (b && c)`。
- **运算符。** 比较运算符不能连用：在 `a < b < c` 或 `a == b == c` 中，第二个比较运算符报 `syntax.expected`（"comparison operators cannot be chained; add parentheses"），解析器会吞掉整条链的其余部分，并把整条链变成一个错误节点。带括号的写法（如 `(a == b) == c`）是普通比较。前置 `-` 和 `!` 可以重复书写。在 `style_value` 中，数字之前的前置 `-` 保持不变：样式值是字面量，不是表达式。
- **分隔符。** 参数列表、列表字面量、`action` 类型的参数列表、动作块的参数列表和导入列表的各项之间需要逗号，且允许一个尾随逗号。类型参数列表 `<...>` 恰好包含一个类型，不带逗号。在 `action` 块中，语句之间的逗号可选；记录字段之间的逗号同样可选。样式条目、主题条目和组件字段之间没有分隔符。
- **修饰符。** 修饰符位于可选参数列表之后、子元素块之前；放在子元素块之后会报语法错误。每个修饰符都必须带括号，例如不带 `()` 的 `.bold` 是语法错误。
- **嵌套深度限制。** `parse()` 允许的最大嵌套深度为 64，覆盖元素、插槽节点与控制流嵌套、括号表达式、列表字面量、参数列表、类型参数、动作块以及表达式高度，其中每个前置运算符、每一步 `.name` 或 `.name(...)`、每个列表字面量和每次记录构造都使高度增加一层；整条 `if` / `else if` / `else` 链以迭代方式解析，只计作一层嵌套，控制流节点与条件表达式都是如此，而条件表达式的高度比其最高的条件或值多一层；超限报 `syntax.depth`。`parse_with_max_depth` 将调用方传入的深度钳制在 `1..=256`。

## 四、文件、导入与组件

### 声明与导入

`.wf` 文件可以按任意顺序包含 `import`、`style`、`theme`、`record`、`context` 和 `component` 声明。样式、主题、记录、上下文和组件都可以在同文件声明之前被引用。`pub style`、`pub theme`、`pub record`、`pub context` 和 `pub component` 使对应声明可以被其他文件导入。

`FileResolver` 将项目根目录锚定在入口文件规范化目标（解析符号链接与联结后的入口路径）所在的目录。入口文件本身可以使用任意文件名（例如 `entry.txt` 可通过 `weft check`）。

每条 `import` 声明指定一个相对路径以及目标模块中由花括号包裹的非空 `pub style`、`pub theme`、`pub record`、`pub context` 与 `pub component` 名称列表：

- 每个导入路径都必须带有小写 `.wf` 扩展名（`import "a.WF"` 报 `module.import`）。
- 路径相对于发起导入的文件解析，`/` 和 `\` 均作为路径分隔符。
- `.` 和空路径段会被忽略。`..` 向上回退一级目录，但不能越出项目根目录（`./sub/../a.wf` 可解析，而入口目录中的 `../a.wf` 报 `module.import`）。
- 目标文件的规范路径必须留在项目根目录内，包括经由符号链接和联结指向的目标。
- 只有 `pub style`、`pub theme`、`pub record`、`pub context` 和 `pub component` 定义可以被导入。导入私有定义报 `module.private`，导入不存在的名称报 `module.missing_export`。导入的名称在当前模块中作为本地绑定生效，不会再次导出。
- 跨过 `module.cycle` 回边的导入组件、上下文或主题保持未解析状态，不产生后续诊断，导入组件也不向组件循环检查添加边。
- 空导入列表（`{}`）是语法错误。

路径规则、可移植性限制与可见性细则见[模块解析](rfcs/0002-wf-style-and-modules.md#module-resolution)。

跨文件导入样式的完整双文件工程见 [examples/counter/](../examples/counter/)；跨文件导入样式、主题、记录、上下文与组件的完整三文件工程见 [examples/checklist/](../examples/checklist/)；基于实验性 `weft-host` 嵌入 crate 托管的双文件 Todo 应用见 [examples/todo/](../examples/todo/)。

### 入口组件与命名空间

`weft run`、`weft dev`、`weft snapshot` 和 `weft play` 执行入口文件中声明的第一个组件。组件可以调用同文件中声明的其他组件或导入的 `pub component`（第八节）；`weft check` 校验所有可达模块，`weft ir` 先打印入口组件，再打印其他文件中被传递调用的组件。

`weft check` 接受不含任何组件的文件（例如纯样式模块）。使用 `weft run` 运行无组件文件会输出 ``error: no component found in `PATH` `` 并以退出码 1 结束；`weft snapshot` 会报告 `snapshot.component`，`weft play` 会报告 `play.component`。

在同一文件中，组件、上下文、记录、样式和主题共用一个命名空间，导入的名称也计入其中。同一名称被声明或导入两次报 `name.duplicate`，但两个样式重名仍报 `style.duplicate`（第九节）。记录不能使用内置类型的名称（`int`、`float`、`string`、`bool`、`theme`、`list`、`option` 或 `action`），组件也不能使用内置元素的名称（`Column`、`Row`、`Text`、`Button`、`TextInput`、`ScrollView`）或 `slot`，否则均在对应名称处报 `name.duplicate`。字段名属于各组件自己的命名空间，因此字段可以与所属组件、某个上下文、某个记录、某个样式、某个主题或 `slot` 同名。

下面的示例让一个记录、一个样式和一个组件使用同一名称，样式和组件各报一条 `name.duplicate`：

<!-- check: name.duplicate name.duplicate -->
```weft
record Card { title: string }
style Card { padding: 8 }
component Card { view { Text("x") } }
```

## 五、字段与类型

组件可以声明 `prop`、`state`、`derived` 和 `inject` 字段，以及可选的 `provide` 成员、可选的 `theme = expr` 成员（最多一个，见第八节）、`on_mount` 与 `on_unmount` 生命周期钩子（每种最多一个，见第八节）和 `view` 块。`prop` 与 `state` 保存值；`derived` 根据其他字段计算得出；`inject` 声明由上下文填充的只读字段（第八节）。同一组件内的字段名必须唯一（`name.duplicate`）；生命周期钩子与 `theme = expr` 不声明名称，因此名为 `on_mount`、`on_unmount` 或 `theme` 的字段可以与它们共存。

### 类型与默认值

类型标注可以写以下类型之一：

| 类型 | 含义 | 默认值 |
| --- | --- | --- |
| `int` | 有符号 64 位整数 | `0` |
| `float` | 64 位 IEEE 浮点数 | `0.0` |
| `string` | UTF-8 字符串 | `""` |
| `bool` | 布尔值（`true` 或 `false`） | `false` |
| `list<T>` | 由 `T` 值组成的不可变有序序列（见[列表](#列表)） | `[]` |
| `option<T>` | 无值（`none`）或一个类型为 `T` 的值（`some(x)`）（见[可选值](#可选值)） | `none` |
| 记录名 | 该记录类型的值（见[记录](#记录)） | 若每个字段都声明了默认值，则为由这些默认值构成的记录；否则没有默认值 |
| `theme` | 已声明的主题值，只能作为字段或上下文的完整类型（见[主题](#主题)） | 无（没有默认值） |
| `action`、`action(T, ...)` | 接受所列参数的回调，只能作为 `prop` 的完整类型 | 什么都不做的回调（不带初始化表达式） |

类型标注遵循以下规则：

- **名称。** 除 `int`、`float`、`string`、`bool`、`theme`、`list`、`option` 和 `action` 以外，类型名必须是本文件声明或导入的记录。未知的类型名、不是恰好带一个 `<...>` 参数的 `list` 或 `option`，以及其他类型上的 `<...>` 参数，均报 `type.unknown`。
- **嵌套。** 列表、可选值与记录可以相互嵌套，最多 32 层：`int` 的深度为 0，`list<int>` 和 `option<int>` 的深度为 1，`list<option<int>>` 的深度为 2，记录比它最深的字段再深一层。第一个使类型超过该深度的标注、记录声明或表达式报 `type.depth`。由初始化表达式推导出的类型（包括 `state a = some(0)`、`state b = some(a)` 这样的链）同样计入。被这样报告的表达式此后没有类型，因此不会再引出其他诊断。
- **动作类型。** `action` 类型用于声明回调 `prop`，例如 `prop on_select: action(int)`。出现在其他位置时报 `action.context`：作为 `state` 或 `derived` 字段的类型、作为 `context` 类型、记录字段的类型、列表元素或可选值内部类型，或另一个 `action` 类型的参数类型。回调 `prop` 不能带初始化表达式（`action.context`）。回调 `prop` 可以在动作块中以语句形式调用、由调用方通过动作块或转发相同 `action` 类型的回调 `prop` 来提供（第八节和第十节），在无参数时转发给 `on_click` 或 `on_submit`，或在类型为 `action(string)` 时转发给 `on_change`。把回调当作值读取或在表达式位置调用它会报 `action.context`。
- **推导。** 当字段带有初始化表达式时，类型标注可省略，此时由初始化表达式推导类型。既无类型标注又无初始化表达式的 `prop` 或 `state` 报 `field.initializer`。`derived` 字段必须提供初始化表达式，否则报 `field.initializer`。`inject` 字段从所命名的上下文取得类型，不书写类型标注也不带初始化表达式。
- **默认值。** 带有类型标注但省略初始化表达式的 `prop` 或 `state` 使用其类型的默认值。若 `state` 的类型没有默认值（例如 `theme` 或带必填字段的记录），则必须提供初始化表达式（`field.initializer`）。这种类型的 `prop` 在声明处可以通过 `weft check`，每次组件调用都必须传入该 `prop`（`prop.missing`）。CLI 命令（`weft run`、`weft dev` 和 `weft snapshot`）不会传入根组件 `prop`，因此入口组件带有这类 `prop` 时会在首帧之前失败，错误信息会指出该 `prop`，例如 ``root component `App` requires prop `todo` ``；通过实验性 `weft-host` crate 嵌入程序的 Rust 宿主可以通过 `App::set_prop` 供给初始根 `prop`（[RFC 0010](rfcs/0010-embedding-api-and-host-bridge.md)）。
- **转换。** 唯一的隐式类型转换是 `int` 到 `float`。凡是按期望类型检查值的位置都适用：带标注字段的初始化表达式、记录字段或上下文默认值、`provide` 表达式、动作赋值、组件 `prop` 参数、回调调用参数、记录构造或 `with` 的参数、列表方法的参数、处于期望类型位置的 `some(...)` 参数、`unwrap_or` 的参数，以及元素类型为 `float` 的列表字面量中的每个元素。其他类型不匹配均报 `type.mismatch`（例如 `state x: int = 1.5`）。列表值与可选值不会整体转换（见[列表](#列表)与[可选值](#可选值)）。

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

下面的示例依赖记录类型和列表类型的默认值，并标注了一个嵌套列表，其类型以两个 `>` 记号结尾（`weft check` 通过）：

<!-- check: ok -->
```weft
record Point { x: float = 0, y: float = 0 }

component Defaults {
    prop origin: Point
    state samples: list<float>
    state grid: list<list<int>> = [[1, 2], []]
    derived count = samples.len()
    derived x = origin.x
    view { Text("{count} {x}") }
}
```

下面的示例用 `option<int>` 标注字段，用模式分支读取它，并用 `none` 重置它（`weft check` 通过）：

<!-- check: ok -->
```weft
component Optional {
    state picked: option<int>
    view {
        if some(n) = picked {
            Button("Picked {n}", on_click: { picked = none })
        } else {
            Button("Pick", on_click: { picked = some(1) })
        }
    }
}
```

下面的示例声明了两个回调 `prop` 和一个 `action` 类型的 `state`。只有 `state` 被拒绝，产生 `action.context`：

<!-- check: action.context -->
```weft
component Callbacks {
    prop on_done: action
    prop on_pick: action(int, string)
    state saved: action(int)
    view { Text("x") }
}
```

### 记录

`record` 声明定义一个带类型字段的具名类型。`pub record` 还使它可以被其他文件导入（第四节）。

- **字段。** 每个字段有名称和类型，类型可以是标量、列表、可选值或其他记录。同一记录内的字段名必须唯一（`name.duplicate`）。
- **字段默认值。** 以 `= expression` 声明的字段在构造记录时可以省略；没有默认值的字段是必填的（包括未写 `= none` 的 `option<T>` 字段）。默认值是常量表达式：可以包含字面量、运算符、条件表达式、列表字面量、可选值（`none`、`some(...)`）和记录构造，也可以读取这些值的字段、调用它们的方法，但除可见主题外，不能引用组件字段或其他任何名称（`name.undefined`）。记录字段不能保存主题，因此默认值中的主题名仍是错误，例如 `a: int = dark` 报 `type.mismatch`。
- **默认值的求值时机。** 引擎在程序启动或重载时、创建任何组件实例之前，按世代把每个字段默认值求值一次，从未使用的记录也不例外。同一世代中的所有实例共享已保存的默认值，这些默认值只向世代的保留值预算计费一次；省略某个字段的构造会使用已保存的值。默认值求值失败（例如计算得到的除零或超出保留值预算）会使 `weft run`、`weft dev` 和 `weft snapshot` 在首帧之前停止。在 `weft dev` 中，默认值失败的重载会被拒绝，正在运行的程序保持不变。
- **递归。** 记录不能经由任何字段类型、列表元素类型与可选值内部类型的链条包含自身（例如 `record Node { next: option<Node> = none }`），这种环中的每个记录各报一条 `type.recursive`。记录还依赖其字段默认值所构造的每个记录；这类依赖成环时（例如 `record R { b: bool = R() == R() }`），在该默认值处报 `type.recursive`。两项检查同样适用于从未使用的记录。
- **构造。** `Todo(id: 1, title: "Milk")` 用命名参数构造记录，参数顺序任意。缺少必填字段或出现未知字段报 `record.field`，重复的字段报 `argument.duplicate`，位置参数报 `element.arity`。每个参数都按其字段类型检查。在表达式中，`Name(...)` 的名称必须是记录：若是回调则报 `action.context`，其他名称报 `name.undefined`。
- **访问与更新。** `todo.title` 读取字段。未知字段，或对非记录值读取字段，报 `record.field`。`todo.with(done: true)` 返回替换了指定字段的副本，遵循构造规则，只是每个字段都可省略。记录没有其他方法（`call.unknown`）。
- **相等。** `==` 和 `!=` 逐字段比较两个同一记录类型的记录（第六节）。记录没有顺序。
- **同一性。** 记录是名义类型：字段相同的两个记录是不同的类型。在 `weft dev` 中，只有类型未改变的 `state` 才会在重载后保留其值。记录类型未改变，是指其定义文件、名称、字段名、字段顺序和字段类型全部一致。默认值不属于类型的一部分。

下面的示例声明了带默认值的记录，构造它、读取其字段，并用 `with` 更新它（`weft check` 通过）：

<!-- check: ok -->
```weft
record Todo {
    id: int,
    title: string = "untitled",
    done: bool = false,
}

component Detail {
    state todo = Todo(id: 1, title: "Milk")
    derived title = todo.title
    derived done = todo.done
    view {
        Column(gap: 8) {
            Text("{title}: {done}")
            Button("Done", on_click: { todo = todo.with(done: true) })
        }
    }
}
```

下面的示例省略了必填字段 `id`，并读取了 `Todo` 未声明的字段，产生两条 `record.field` 诊断：

<!-- check: record.field record.field -->
```weft
record Todo { id: int, title: string = "untitled" }

component Missing {
    state todo = Todo(title: "Milk")
    derived color = todo.color
    view { Text("x") }
}
```

下面的记录经由列表包含了自身，产生 `type.recursive`：

<!-- check: type.recursive -->
```weft
record Tree { value: int, children: list<Tree> }

component Forest {
    view { Text("x") }
}
```

下面的默认值引用了组件字段，而常量表达式不允许这样做，产生 `name.undefined`：

<!-- check: name.undefined -->
```weft
record Config { size: int = base }

component Constant {
    state base: int = 4
    state config: Config
    view { Text("x") }
}
```

下面的 `state` 属于带必填字段的记录类型，却没有初始化表达式，产生 `field.initializer`：

<!-- check: field.initializer -->
```weft
record Todo { id: int }

component Required {
    state todo: Todo
    view { Text("x") }
}
```

### 列表

`list<T>` 值是由 `T` 值组成的不可变有序序列。列表字面量写作 `[a, b, c]`，允许一个尾随逗号。

- **元素类型。** 没有期望类型时，列表字面量的元素类型是各元素的公共类型。`int` 与 `float` 混合时为 `float`，其他混合报 `type.mismatch`。空的 `[]`（包括 `[[]]` 这样的嵌套形式）没有元素类型，报 `type.inference`。
- **期望类型。** 在期望 `list<T>` 的位置，列表字面量的每个元素都按 `T` 检查。因此空的 `[]` 在这些位置有效，嵌套的字面量和记录构造也按同样的方式检查。`list<float>` 中的 `int` 元素在自身求值之后才转换：`[7 / 2]` 作为 `list<float>` 是 `[3.0]`。以下位置具有期望类型：
  - 带标注字段的初始化表达式、记录字段或上下文默认值、`provide` 表达式，以及向字段赋值的值；
  - 记录构造或 `with` 的参数、组件 `prop` 参数，以及回调调用的参数；
  - 列表方法的参数（例如 `xs.append(x)` 中的 `x`）、处于期望类型位置的 `some(...)` 参数，以及 `unwrap_or` 的参数；
  - `==` 或 `!=` 中形态为列表字面量、`none` 或 `some(...)` 的操作数，且另一个操作数不属于这三种形态之一：此时以另一个操作数的类型为期望类型，左右两侧均可。
- **相等。** `==` 和 `!=` 逐元素比较两个同一列表类型的列表（第六节）。当两个操作数都是列表字面量（或其中一个是 `none` 或 `some(...)`）时，各自在没有期望类型的情况下定型，且两者类型必须相同，因此 `[1] == [1.0]` 无论哪种顺序都报 `type.mismatch`。若 `xs: list<int>`，则 `xs == []` 和 `[] == xs` 均有效。列表没有顺序。
- **不变性。** 列表类型是不变的。`list<int>` 值不会转换为 `list<float>`，只有字面量的元素才会转换。
- **方法。** 列表有下表中的四个方法，它们只接受位置参数（命名参数报 `element.arity`）。未知方法报 `call.unknown`，参数个数不对报 `call.arity`。

| 方法 | 结果 |
| --- | --- |
| `xs.len()` | `int`，元素个数 |
| `xs.append(x)` | 在末尾添加 `x` 后的新列表 |
| `xs.remove_at(i)` | 去掉索引 `i` 处元素后的新列表 |
| `xs.set_at(i, x)` | 替换索引 `i` 处元素后的新列表 |

- **索引。** 索引是从零开始的 `int`。超出 `0..len` 的索引是求值错误：在动作中，窗口会输出 `action error: ...`，列表保持原值。
- **限制。** 一个列表最多包含 65,536 个元素。一个值在所有嵌套层级上的列表元素、记录字段与 `some` 值合计最多 65,536 个。超出任一限制都是求值错误（第十二节）。
- **暂不提供。** 没有索引运算符，也没有 `map` 或 `filter`（视图中可使用 `for` 遍历列表，见第八节）。

下面的示例保存一个记录列表，并用列表方法编辑它。`ratios` 表明 `int` 元素在自身求值之后才转换，因此它的第一个元素是 `3.0`（`weft check` 通过）：

<!-- check: ok -->
```weft
record Todo { id: int, title: string = "untitled" }

component Todos {
    state todos: list<Todo> = []
    state ratios: list<float> = [7 / 2, 1.5]
    derived count = todos.len()
    derived empty = todos == []
    view {
        Column(gap: 8) {
            Text("Todos: {count}, empty: {empty}")
            Button("Add", on_click: { todos = todos.append(Todo(id: count)) })
            Button("Rename first", on_click: {
                todos = todos.set_at(0, Todo(id: 0, title: "First"))
            })
            Button("Remove first", on_click: { todos = todos.remove_at(0) })
        }
    }
}
```

下面的空列表没有标注可以提供元素类型，产生 `type.inference`：

<!-- check: type.inference -->
```weft
component Empty {
    state items = []
    view { Text("x") }
}
```

下面的示例把 `list<int>` 值赋给 `list<float>` 字段，并比较两个列表类型不同的字面量，产生两条 `type.mismatch` 诊断：

<!-- check: type.mismatch type.mismatch -->
```weft
component Invariant {
    state whole: list<int> = [1, 2]
    state ratios: list<float> = whole
    derived same = [1] == [1.0]
    view { Text("{same}") }
}
```

下面的示例调用了列表没有的方法，并向 `len` 传入了参数，产生 `call.unknown` 和 `call.arity`：

<!-- check: call.arity call.unknown -->
```weft
component Calls {
    state items: list<int> = [1, 2]
    derived first = items.first()
    derived size = items.len(1)
    view { Text("{size}") }
}
```

### 可选值

`option<T>` 值要么不包含值（`none`），要么包含一个类型为 `T` 的值（`some(x)`）。

- **类型与限制。** 裸 `option` 或带有多个类型参数的 `option` 报 `type.unknown`。`T` 可以是除 `action`（报 `action.context`）与 `theme`（报 `theme.context`）之外的任意类型。
- **构造与期望类型。**
  - `some(x)` 恰好接受一个位置参数：参数个数不对报 `call.arity`，命名参数报 `element.arity`。
  - 没有期望类型时，`some(x)` 的类型为 `option<T>`（`T` 为 `x` 的类型）。在期望 `option<T>` 的位置，`x` 按 `T` 检查，因此 `int` 会转换为 `float`，`some([])` 也会从 `T` 获取元素类型。
  - `none` 与 `[]` 一样需要期望的可选类型；没有期望类型时报 `type.inference`。
  - 在期望非可选类型的位置，`none` 和 `some(...)` 报 `type.mismatch`，且 `some(...)` 的参数只做静默检查，不级联类型诊断。
  - 具有期望类型的位置见[列表](#列表)，包括记录字段与上下文默认值、处于期望类型位置的 `some(...)` 参数以及 `unwrap_or` 的参数。
  - `==` 和 `!=` 对 `none`、`some(...)` 与列表字面量一视同仁：只要另一侧不属于这三种形态之一，就以另一侧的类型为期望类型（左右均可）；若两侧都属于这三种形态，则各自在无期望类型下定型且类型必须相同（`some(1) == some(1.0)` 和 `[1] == some(1)` 报 `type.mismatch`；`none == none`、`[] == some(1)` 和 `some(1) == []` 报 `type.inference`）。
- **方法。** 可选值方法只接受位置参数（命名参数报 `element.arity`）。未知方法报 `call.unknown`，参数个数不对报 `call.arity`。

| 方法 | 结果 |
| --- | --- |
| `o.is_some()` | `bool`，`o` 是否持有值 |
| `o.is_none()` | `bool`，`o` 是否为 `none` |
| `o.unwrap_or(x)` | `o` 持有的值，或当 `o` 为 `none` 时返回 `x`；`x` 以 `T` 作为期望类型检查 |

  `unwrap_or` 仅在 `o` 为 `none` 时才对 `x` 求值，像 `||` 一样短路：当 `z = 0` 时，`some(1).unwrap_or(1 / z)` 求值为 `1`。`derived` 字段仍然依赖 `x` 提及的所有字段。
- **相等。** `==` 和 `!=` 比较两个同一可选类型的可选值：`none == none`，且当按 `T` 的规则 `a == b` 时 `some(a) == some(b)`。不同类型的可选值（例如 `option<int>` 与 `option<float>`）报 `type.mismatch`。可选值没有顺序。
- **默认值。** `option<T>` 的默认值是 `none`，因此省略初始化表达式的带标注 `prop`、`state` 或 `context` 默认取 `none`（从而允许为没有默认值的记录类型声明可选 `prop`）。但记录中类型为 `option<T>` 的字段若未写默认值（如 `= none`）仍是必填字段。
- **类型深度与递归。** `option<T>` 使类型深度加一（`option<int>` 深度为 1，`list<option<int>>` 深度为 2），由初始化表达式推导出的链（如 `state a = some(0)`、`state b = some(a)`）同样受 32 层上限约束（`type.depth`）。经由 `option<T>` 包含自身的记录报 `type.recursive`。
- **显示。** 把可选值用作标签或字符串模板占位符报 `type.mismatch`。可通过模式分支（`if some(x) = expr`，第八节）或 `unwrap_or` 读取其值。
- **预算与热重载。** `some(x)` 在单个值大小上限（65,536）中计 1 个单元，保留时向世代保留单元预算（1,048,576）计 1 个单元，再加上 `x` 内部的嵌套分配；`none` 不计费。在 `weft dev` 中，当 `T` 跨世代保持一致时，`option<T>` 状态会保留迁移。

下面的示例使用了 `option<Task>`、`none`、带期望列表元素类型的 `some(...)`、全部三个可选值方法、`== none` 以及模式分支（`weft check` 通过）：

<!-- check: ok -->
```weft
record Task { id: int, title: string }

component OptionDemo {
    state picked: option<Task> = none
    state scores: option<list<int>> = some([])
    derived has_pick = picked.is_some()
    derived empty_pick = picked.is_none()
    derived heading = picked.unwrap_or(Task(id: 0, title: "None")).title
    derived cleared = picked == none
    view {
        Column(gap: 8) {
            Text("{has_pick} {empty_pick} {cleared} {heading}")
            if some(task) = picked {
                Text(task.title)
            } else {
                Text("Nothing selected")
            }
            Button("Select", on_click: { picked = some(Task(id: 1, title: "Draft")) })
            Button("Clear", on_click: { picked = none })
        }
    }
}
```

下面的示例在没有期望类型的位置书写 `none`（`type.inference`），并把可选值插入字符串模板（`type.mismatch`）：

<!-- check: type.inference type.mismatch -->
```weft
component BadOption {
    state unknown = none
    state picked: option<int> = some(1)
    view { Text("{picked}") }
}
```

### 主题

`theme` 是内置类型，其值为可达模块图中声明的 `theme`（第九节），每个主题由其定义文件与名称共同标识。

- **合法位置。** `theme` 只能作为 `prop`、`state`、`derived` 字段或 `context` 的完整类型。出现在其他任何位置——例如记录字段、`list<theme>`、`option<theme>`、`action` 参数类型，或由 `[dark]`、`some(dark)` 等推导出的类型——均报 `theme.context`。
- **名称与遮蔽。** 仅当作用域内不存在同名的循环名、模式名、回调参数或字段时，表达式中的裸名称才会解析到当前文件可见（本地声明或导入）的主题。字段按各位置既有的作用域规则遮蔽主题，因此声明在 `state` 初始化表达式之后的字段不会在该初始化表达式中遮蔽主题。主题值可以通过 `prop` 或 `context` 传给无法直接命名该主题的其他文件。
- **无默认值。** `theme` 没有默认值：缺少初始化表达式的 `theme` 类型 `state` 或 `context` 报 `field.initializer`；缺少初始化表达式的 `theme` 类型 `prop` 必须在每次调用时传入（`prop.missing`），若声明在入口组件上则会在启动阶段失败。
- **运算。** `==` 和 `!=` 按定义文件与名称比较两个主题值。主题没有顺序（`type.mismatch`）。把主题值用作标签或把 `theme` 字段用作模板占位符报 `type.mismatch`；若 `dark` 只是主题而非字段、参数、循环名或模式名，书写 `"{dark}"` 报 `name.undefined`。
- **预算与热重载。** 主题值不是内存分配，不计入任何预算。在 `weft dev` 中，`theme` 类型的 `state` 仅当候选程序仍声明了同一定义文件与名称的主题时才保留迁移，否则重置为初始化表达式。

下面的示例省略了 `theme` 状态字段的初始化表达式（`field.initializer`），并在 `option` 标注与列表推导中使用了 `theme`（两条 `theme.context`）：

<!-- check: field.initializer theme.context theme.context -->
```weft
theme dark { surface: #1e293b }

component BadThemeTypes {
    state missing: theme
    state wrapped: option<theme> = none
    derived list_len = [dark].len()
    view { Text("{list_len}") }
}
```

### 初始化顺序与派生依赖

`prop` 或 `state` 的初始化表达式只能读取同一组件中声明在它之前的 `prop` 和 `state` 字段。读取声明在后的字段、任意 `derived` 字段或任意 `inject` 字段都会报 `name.undefined`；但若有同名的可见主题，该初始化表达式引用的就是这个主题（见“主题”一节）。

下面的示例中，`total` 在 `base` 声明之前读取了 `base`，产生 `name.undefined`：

<!-- check: name.undefined -->
```weft
component Order {
    state total: int = base * 2
    state base: int = 1
    view { Text("{total}") }
}
```

`derived` 字段可以读取组件中的任意字段（包括 `inject` 字段），不受声明顺序限制。编译器会按依赖关系对 `derived` 字段做拓扑排序。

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

### 比较、逻辑与一元运算符

操作数类型与结果类型如下：

| 运算符 | 操作数类型 | 结果 |
| --- | --- | --- |
| 前置 `-` | `int` 或 `float` | 与操作数类型相同 |
| `!` | `bool` | `bool` |
| `==`、`!=` | 两个数值（`int` 或 `float`，可任意混合）、两个 `string`、两个 `bool`、两个 `theme`、两个同一记录类型的记录、两个同一列表类型的列表，或两个同一可选类型的可选值 | `bool` |
| `<`、`<=`、`>`、`>=` | 两个数值（`int` 或 `float`，可任意混合） | `bool` |
| `&&`、`\|\|` | 两个 `bool` | `bool` |

其他任何组合都会在该运算表达式的范围上报 `type.mismatch`。与算术运算符一样，若某个操作数的类型已因先前的错误而未知，则不再产生新的诊断。字符串、主题、记录、列表和可选值没有顺序，`bool` 也不是数值。`==` 或 `!=` 中的列表字面量、`none` 与 `some(...)` 操作数遵循[列表](#列表)与[可选值](#可选值)中的规则。结果可用于任何接受其类型的位置：`Text(count > 3)` 显示 `true` 或 `false`，而在 `gap` 等数值参数中使用 `bool` 仍报 `type.mismatch`。

求值遵循以下规则：

- **顺序与短路。** 操作数按从左到右的顺序求值。`a && b` 仅在 `a` 为 `true` 时才对 `b` 求值，`a || b` 仅在 `a` 为 `false` 时才对 `b` 求值。未被求值的操作数不会失败：当 `zero` 的值为 `0` 时，`false && 1 / zero == 0` 的结果为 `false`。短路只跳过对该操作数的求值，它所涉及的字段仍会被更新到最新，这类字段所持有的错误不会影响结果。`derived` 字段仍然依赖其表达式中出现的每个字段，因此被跳过的操作数发生变化时重新计算它是无害的。
- **比较。** 两个 `int` 操作数按有符号 64 位整数精确比较。若任一操作数为 `float`，`int` 操作数先转换为最接近的 `f64`（平局取偶），再按 IEEE 754 比较。Weft 的浮点数始终有限，因此每次比较都有确定的结果，`0.0 == -0.0` 为 `true`。超过 2^53 后转换可能发生舍入，所以 `9007199254740993 == 9007199254740992.0` 为 `true`。因此，超过 2^53 后，`int` 与 `float` 的混合相等比较不具有传递性：`9007199254740993` 和 `9007199254740992` 都等于 `9007199254740992.0`，但彼此不相等。字符串按精确的 UTF-8 字节比较，布尔值按值比较，主题按定义文件与名称比较。记录逐字段比较，列表逐元素比较（长度不同的列表不相等），可选值按结构比较（`none == none`，当 `a == b` 时 `some(a) == some(b)`），内部值均遵循上述规则。
- **取负。** 整数取负与其他整数运算符一样饱和，因此 `-9223372036854775807 - 1` 的相反数是 `9223372036854775807`。字面量 `-9223372036854775808` 无法书写，因为 `9223372036854775808` 超出整数字面量的范围。浮点数取负只翻转符号，不会失败；`0.0` 的相反数是负零，显示为 `-0`。

在元素参数 `gap`、`padding`、`width`、`height` 和 `size` 中，编译器也会折叠前置 `-`（第八节）。比较运算符和逻辑运算符产生 `bool`，不参与数值折叠。

下面的示例综合使用了比较运算符、`&&`、`||`、`!` 与前置 `-`（`weft check` 通过）：

<!-- check: ok -->
```weft
component Operators {
    state count: int = 3
    state ratio: float = 1.5
    state name: string = "weft"
    state enabled: bool = true
    derived delta: int = -count + 10
    derived ready: bool = enabled && count >= 3 || name == "debug"
    derived inverted: bool = !enabled
    derived mixed: bool = count < ratio * 4
    view { Text("{delta} {ready} {inverted} {mixed}") }
}
```

下面的示例对两个字符串比较大小，产生 `type.mismatch`：

<!-- check: type.mismatch -->
```weft
component Unordered {
    state name: string = "weft"
    derived bad: bool = name < "z"
    view { Text("{bad}") }
}
```

下面的示例连用了两个比较运算符，产生 `syntax.expected`；应改写为 `0 < n && n < 10`：

<!-- check: syntax.expected -->
```weft
component Chained {
    state n: int = 5
    derived inRange: bool = 0 < n < 10
    view { Text("{inRange}") }
}
```

### 条件表达式

`if cond { a } else { b }` 是一个表达式，求值结果是其中一个值。第一个块之后可跟任意数量的 `else if cond { ... }` 分支，每个块恰好包含一个表达式，最后的 `else` 不可省略（`syntax.expected`）。它的优先级与 `primary` 相同：`-if a { 1 } else { 2 }` 对结果取负，`if a { xs } else { ys }.len()` 对结果调用 `len`。若要显示或隐藏元素，请使用第八节的控制流节点。

- **条件。** 每个条件的类型都必须是 `bool`（否则在条件处报 `type.mismatch`）。
- **有期望类型时的值。** 当所在位置已有类型（例如带类型注解的字段、`prop` 或记录字段）时，每个值都按单独出现在该位置的方式检查：`int` 值转换为 `float`，`none` 与 `[]` 从该类型取得自己的类型。
- **没有期望类型时的值。** 类型由第一个不是 `none`、`some(...)` 或列表字面量的值决定；若没有这样的值，则由第一个不是 `none` 或 `[]` 的值决定。其余值必须符合该类型（否则在该值处报 `type.mismatch`），但 `int` 与 `float` 值可以混用，结果为 `float`。因此 `if a { none } else { some(1) }` 的类型是 `option<int>`，而 `if a { none } else { none }` 报 `type.inference`。
- **允许的类型。** 结果可以是任何值类型，包括记录、列表、可选值和主题，但不能是回调（`action.context`）。参数 `align` 与 `weight` 仍只接受裸名称，`bind:` 仍只接受 `state` 名称。
- **求值。** 条件按源码顺序求值，直到某个条件为 `true`。其后的条件以及未被选中的值不会求值，因此不会失败。`int` 值在求值之后才转换为 `float`。与 `&&` 和 `||` 一样，`derived` 字段依赖表达式中出现的每个字段，包括未被选中的值中的字段。
- **身份。** 条件表达式不创建实例，也不产生新的元素出现，因此标签或参数通过它变化的元素会保留焦点、按压和滚动偏移。`TextInput` 也会保留编辑状态，除非条件表达式改变了它的值：此时编辑文本会像其他任何值变化一样被刷新（第八节）。

下面的示例在 `derived` 字段、尺寸参数、标签和动作中使用条件表达式（`weft check` 通过）：

<!-- check: ok -->
```weft
component Conditional {
    state count: int = 1
    state wide: bool = false
    derived label: string = if count == 1 { "1 item" } else { "{count} items" }
    derived level: string = if count > 90 { "high" } else if count > 50 { "medium" } else { "low" }
    derived ratio: float = if wide { 7 / 2 } else { 1.5 }

    view {
        Column(gap: if wide { 16 } else { 8 }) {
            Text(label)
            Text("{level} {ratio}")
            Button(if wide { "Narrow" } else { "Wide" }, on_click: { wide = !wide })
            Button("+1", on_click: { count = if count < 99 { count + 1 } else { 0 } })
        }
    }
}
```

下面的示例省略了最后的 `else`，报 `syntax.expected`：

<!-- check: syntax.expected -->
```weft
component NoElse {
    state busy: bool = true
    view { Text(if busy { "Working" }) }
}
```

下面的示例混用了 `int` 与 `string` 值，报 `type.mismatch`：

<!-- check: type.mismatch -->
```weft
component MixedValues {
    state known: bool = true
    derived shown = if known { 1 } else { "unknown" }
    view { Text(shown) }
}
```

### 零除数处理

在类型正确的数值表达式中，除以字面量 `0` 或 `0.0`（可带前置负号，如 `-0` 或 `-(0.0)`）在检查阶段即报 `number.division_by_zero`：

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

- **字面量零。** 类型正确的数值表达式中出现字面量 `0` 或 `0.0` 作为除数（可带前置负号，如 `-0` 或 `-(0.0)`）时，检查阶段报 `number.division_by_zero`，且只报一次。
- **尺寸参数中的折叠零。** 在元素参数 `gap`、`padding`、`width`、`height` 和 `size` 中，编译器会折叠常量子表达式。若除数折叠为零（例如 `padding: n / (2 - 2)` 或 `size: n / (1.0 - 1.0)`），检查阶段即报 `style.value`，即使分子读取了字段，也即使后续修饰符覆盖了该参数（例如 `Column(padding: 1 / (2 - 2)).padding(4)`）。当整个参数是一个条件表达式时，它的每个值各自折叠，与哪个值被选中无关。位于更大表达式内部的条件表达式不参与折叠，其各个值也不折叠。
- **其余位置的计算零。** 其他位置的计算零除数可通过 `weft check`，并在求值阶段报错。这涵盖 `prop`/`state`/`derived` 初始化表达式、标签、动作，以及除数读取字段的尺寸参数（例如 `z` 为 `0` 时的 `padding: 4 / z`）。在 `weft run` 中，失败的 `state` 初始化表达式（如 `1 / (2 - 2)`）会在打开窗口前以 `runtime error: integer division by zero` 终止。在 `weft snapshot` 中，`Text(1 / (2 - 2))` 和 `padding: 4 / z` 报 `snapshot.frame`，上方的 `LateDivide` 示例报 ``snapshot.frame: derived field `ratio` failed: integer division by zero``。
- **被覆盖的响应式参数不会求值。** 对于 `Column(padding: 4 / z).padding(4)`，`weft snapshot` 可正常成功，因为 `weft-engine` 仅求值最终生效的样式绑定（第九节）。

这一检查期与求值期的分界已在 `crates/weft-engine/src/baseline_tests.rs` 中表征，在 M2.5 中保持不变。

### 动作上下文与值显示格式

动作块（无论是否带有参数列表）在文法中属于 `primary` 表达式，但仅允许作为 `on_click`、组件回调 `prop` 参数的值，或作为 `on_mount`/`on_unmount` 生命周期钩子；出现在其他位置（包括作为非回调 `prop` 参数）会报 `action.context`。

值在标签或字符串模板中显示时遵循以下格式：

- `int` 按十进制输出。
- `float` 采用 Rust 默认的 `f64` `Display` 格式，不使用科学计数法：`1.0` 输出为 `1`，`0.1 + 0.2` 输出为 `0.30000000000000004`，`1000000000000000000000.0` 输出为 `1000000000000000000000`，`0.0000001` 输出为 `0.0000001`。
- `bool` 输出为 `true` 或 `false`。

### 可显示类型

标签和字符串模板只显示 `int`、`float`、`string` 和 `bool` 值。把列表、记录、可选值、主题或回调用作标签或占位符会报 `type.mismatch`。要显示这类值的一部分，可以用可显示类型的表达式作为标签，例如 `Text(todo.title)` 或 `Text(todos.len())`，通过 `if some(x) = expr` 或 `unwrap_or` 解包可选值，也可以在占位符中引用一个可显示类型的 `derived` 字段。

下面的示例把列表插入字符串模板，产生 `type.mismatch`：

<!-- check: type.mismatch -->
```weft
component Shown {
    state items: list<int> = [1, 2]
    view { Text("Items: {items}") }
}
```

## 七、字符串模板

在字符串字面量中，`{` 开启一个占位符并延伸至下一个 `}`。若花括号之间的文本在去除首尾空白后匹配 ASCII 标识符形态（`[A-Za-z_][A-Za-z0-9_]*`，包含保留字拼写），则被视为占位符名称。花括号内允许空白，例如 `{ count }`。占位符会插入该字段、动作块参数、外层循环变量或外层可选值模式绑定的当前值，该名称必须属于可显示类型（第六节）。整个模板表达式的结果类型为 `string`。

若占位符名称不对应组件中已声明的字段、参数、循环变量或可选值模式绑定，则报 `name.undefined`（作用域内无匹配本地名称时的主题声明名，例如 `"{dark}"`，同样报 `name.undefined`）。由于保留字也符合标识符拼写，`{true}`、`{view}` 和 `{for}` 同样会报 `name.undefined`。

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
| `TextInput` | 恰好 1 个（值），或带 `bind` 时为无 | `bind`、`on_change`、`on_submit`、`placeholder` | 不允许 |
| `ScrollView` | 无 | `gap`、`padding`、`align`、`width`、`height` | 允许 |

参数校验遵循以下规则：

- 位置参数数量不正确报 `element.arity`，包括既无位置值参数又无 `bind`、或位置参数多于 1 个的 `TextInput`。
- `Text`、`Button` 或 `TextInput` 带有子元素块报 `element.children`。
- 同一命名参数重复传入报 `argument.duplicate`。
- 在已知元素上传入该元素不支持的命名参数（包括任何元素都不使用的名称）报 `argument.unsupported`。
- `argument.unknown` 仅在未知元素上传入任何元素都不使用的参数名时报告。内置元素识别的参数名集合为 `align`、`weight`、`gap`、`padding`、`width`、`height`、`size`、`on_click`、`bind`、`on_change`、`on_submit` 和 `placeholder`。
- 位置参数与命名参数可以按任意顺序书写。
- `Text` 与 `Button` 的标签必须是可显示类型的值：`int`、`float`、`string` 或 `bool`。非字符串值采用第六节的显示格式。以列表、记录、选项、主题或回调作为标签报 `type.mismatch`。
- 在 `TextInput` 上，位置值与 `placeholder` 都必须是 `string` 表达式，其他任何类型报 `type.mismatch`。二者在每一帧中都会像标签一样重新求值。
- 数值参数（`gap`、`padding`、`width`、`height`、`size`）接受任意 `int` 或 `float` 表达式，并可读取字段。非数值表达式报 `type.mismatch`。折叠为常量的值（包括前置 `-`）会在检查阶段按第九节的范围规则校验并报 `style.value`，包括折叠零除数（第六节）。例如，`width: -4` 折叠为负数并报 `style.value`，而 `gap: -(2 - 4)` 是合法的。当整个参数是一个条件表达式时，它的每个值都按此校验，条件则从不折叠，因此 `gap: if true { 4 } else { -4 }` 报 `style.value`。读取字段的表达式，以及位于更大表达式内部的条件表达式，在构帧时校验范围。
- 枚举参数使用裸名称：`align` 接受 `start`、`center`、`end` 或 `stretch`；`weight` 接受 `regular`、`medium` 或 `bold`。传入字符串或其他值报 `argument.enum`。
- `Button` 的 `on_click` 与 `TextInput` 的 `on_submit` 接受无参数的动作块或转发的无参回调 `prop`（第十节）。
- `TextInput` 的 `on_change` 接受带一个参数的动作块（接收提议的 `string`）或类型为 `action(string)` 的转发回调 `prop`。参数个数不符的动作块或签名不符的转发回调报 `type.mismatch`；其他任何值报 `action.context`。
- `ScrollView` 接受与 `Column` 相同的命名参数，并遵循相同的类型、校验与默认值规则。

下面的示例展示了 `Column`、`Row`、`Text` 与 `Button` 及布局、响应式尺寸、枚举与动作参数（`weft check` 通过）：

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

### `TextInput` 与 `bind:`

`TextInput` 是受控的单行输入框：`TextInput(value, on_change: |text| { ... }, on_submit: { ... })` 显示 `value`，每次编辑都以完整的新文本向 `on_change` 提出修改，并在按下 Enter 时执行 `on_submit`。

`TextInput(bind: name)` 是 `TextInput(name, on_change: |text| { name = text })` 的编译器语法糖，将输入框绑定到编写该元素的组件（作者组件——在插槽内容中即为编写该插槽内容的组件）的 `string` 类型 `state` 字段：

- **目标规则。** `bind` 的参数必须是裸名称：
  - 未知名称报 `name.undefined`；
  - 解析到 `state` 字段以外任何目标的名称（包括 `prop`、`derived` 或 `inject` 字段、循环变量、模式绑定、回调参数或可见主题）报 `bind.target`；
  - 任何其他表达式（例如 `draft.title` 或 `"text"`）同样报 `bind.target`；
  - 类型不是 `string` 的 `state` 字段报 `type.mismatch`。
- **冲突规则。** 将 `bind` 与位置值参数或 `on_change` 同时使用会在 `bind` 参数处报 `bind.conflict`。`on_submit` 与 `placeholder` 可以与 `bind` 自由组合。
- **降级。** 编译器将 `bind: name` 降级为读取该字段的值表达式（携带该名称的源码区间）以及一个合成动作：该动作带一个参数 `text: string` 和一条将该参数赋给该字段的语句（动作、参数与语句均携带整个 `bind` 参数的源码区间）。降级后通过已解析的标识（而非名称）引用字段与参数，因此 `bind: text` 可正常绑定名为 `text` 的字段而不与合成参数冲突（合成参数豁免于动作参数命名规则），在插槽内容中也会写入作者组件的字段。`weft ir` 打印降级后的形式。

下面的示例在 `ScrollView` 中组合使用带 `bind:`、`placeholder` 与 `on_submit` 的 `TextInput`（`weft check` 通过）：

<!-- check: ok -->
```weft
component TodoInput {
    state draft: string = ""
    state items: list<string> = []
    view {
        ScrollView(gap: 8, padding: 12) {
            TextInput(
                bind: draft,
                placeholder: "Add a task...",
                on_submit: {
                    items = items.append(draft)
                    draft = ""
                },
            )
            for item in items {
                Text(item)
            }
        }
    }
}
```

下面的示例将 `bind` 指向 `prop`（`bind.target`）并将 `bind` 与位置值参数混用（`bind.conflict`）：

<!-- check: bind.conflict bind.target -->
```weft
component BadBind {
    prop title: string = "Read-only"
    state draft: string = ""
    view {
        Column {
            TextInput(bind: title)
            TextInput(draft, bind: draft)
        }
    }
}
```

### 组件调用

名称不是内置元素的节点会解析到同文件中声明的组件（不限声明顺序）或导入的 `pub component`。其他名称报 `element.unknown`。

组件调用上的参数为命名参数，用于设置被调组件的 `prop` 字段：

- 位置参数在该参数处报 `element.arity`。
- 不是被调组件 `prop` 的名称（包括 `state` 和 `derived` 字段）在该参数处报 `argument.unsupported`。
- 重复参数在重复的参数处报 `argument.duplicate`。
- 每个值参数以对应 `prop` 的类型作为期望类型进行检查，因此 `int` 会转换为 `float`，列表字面量也会获取该 `prop` 的元素类型。其他类型不匹配在该参数处报 `type.mismatch`。即使调用方未导入被调组件记录类型 `prop` 对应的记录，该调用也能正常工作，因为类型表在整个模块图中共享。
- 既未传入、自身又没有初始化表达式且其类型没有默认值（例如带必填字段的记录）的 `prop`，每个缺失 `prop` 都在调用名称处报一次 `prop.missing`。回调 `prop` 从不缺失：省略的回调什么都不做。
- 组件调用上的样式修饰符在该修饰符处报 `style.target`。
- 回调 `prop` 接受参数个数与该 `prop` 的 `action` 类型匹配的动作块（第十节），或接受调用方转发的具有完全相同 `action` 类型的回调 `prop`。不同的 `action` 类型或其他任何值在参数处报 `type.mismatch`（参数个数不符时报在动作块的参数列表处）。把动作块传给非回调 `prop` 报 `action.context`。

在运行时，组件调用按以下规则执行：

- **实例与响应式 `prop`。** 每次被渲染的调用都会在其渲染父实例作用域的子作用域中创建一个独立的组件实例，拥有自己的 `prop`、`state` 和 `derived` 字段。同一程序世代的所有实例共享同一个响应式运行时以及同一份预先求值的记录默认值。每个传入的值参数会成为被调组件作用域内的响应式 memo，在调用方上下文中求值并由被调组件保留；调用方已保留的分配会被零额外成本共享。省略的值 `prop` 取其初始化表达式或类型默认值，省略的 `prop` 与 `state` 初始化表达式按声明顺序各执行一次（且可读取 `prop`）。对 `prop` 和 `derived` 字段的读取会立即看到同一响应式批处理中先前写入的值，无需先准备一帧。
- **片段（Fragment）。** 组件本身不添加布局节点；其 `view` 根节点按顺序直接拼接在调用位置与其兄弟节点之间。

### 插槽

组件的 `view` 可以声明插槽出口，用于渲染调用方提供的内容：

- 裸 `slot` 是默认插槽出口，`slot(name)` 是命名插槽出口。
- 在同一个组件的 `view` 中，每个插槽名（包括默认插槽）最多只能有一个出口，放置在 `if` 分支中或传给其他组件的内容中的出口也计入在内。第二个出口在该出口处报 `slot.duplicate`。
- 出现在 `for` 循环体内的出口（包括循环内组件调用所传内容中的转发出口）在出口处报 `slot.context`；它不计入 `slot.duplicate`，调用方仍能看到该插槽已被声明。
- 可运行的根组件中允许存在插槽出口，并渲染为空；调用方未提供内容的插槽出口同样渲染为空。
- 在组件调用的子块中，除 `slot(name) { ... }` 之外的节点（包括 `if` 与 `for` 节点）构成默认插槽内容，每个 `slot(name) { ... }` 为 `name` 提供内容。书写 `slot { ... }` 是语法错误（`syntax.expected`）。
- **作用域与渲染父实例。** 插槽内容在被调组件布局中的出口位置原地渲染，但仍按调用方的词法作用域求值：标识符读取调用方的字段与外层循环变量，动作在调用方实例中执行。插槽内容创建的组件实例以出口所属实例作为其渲染父实例（对于转发的内容，则是转发链末端出口所属的实例）。
- 组件可以把出口放进传给另一个组件的内容里，从而转发自己的插槽内容，例如 `Panel { slot }` 或 `Panel { slot(footer) { slot(footer) } }`。内容最多渲染一次。
- 插槽内容错误：
  - 当被调组件没有默认出口时提供默认内容，在调用处报 `element.children`。
  - 为被调组件没有出口的名称提供内容，在提供者的名称处报 `slot.unknown`。
  - 在同一次调用中为同一名称写两个提供者，在第二个提供者处报 `slot.duplicate`。
  - 提供者出现在组件调用子块的直接子节点以外的任何位置（包括 `view` 根部、内置元素内部、嵌套在另一个提供者内部，或位于子块中的 `if` / `for` 内部），在该提供者处报 `slot.context`。

### 控制流

视图支持条件分支（`if`/`else if`/`else`）与循环（`for`）。

- **条件。** `if cond { ... }` 后可跟任意数量的 `else if cond { ... }` 分支以及可选的 `else { ... }`。每个布尔条件表达式的类型都必须是 `bool`（否则在条件处报 `type.mismatch`）。执行时渲染首个条件求值为 `true`（或模式匹配成功）的分支；若无匹配分支，存在 `else` 则渲染 `else`，否则不渲染任何节点。
- **模式分支。** 任意 `if` 或 `else if` 分支均可写作 `if some(x) = expr { ... }`（按五个连续记号 `some`、`(`、名称、`)`、`=` 识别；其他以 `some(` 开头的形式均作为普通表达式解析，因此 `if some(1) == o { ... }` 是比较运算）。
  - `expr` 必须具有 `option<T>` 类型（`type.mismatch`）且此处没有期望类型，因此 `if some(x) = none` 报 `type.inference`。
  - 当 `expr` 求值为 `some(v)` 时进入该分支，并将 `x` 绑定到 `v`（类型为 `T`），作用域仅限该分支主体（后续分支中不可见）。当 `expr` 为 `none` 时跳过该分支并继续检查后续分支。
  - `x` 遵循循环名称的只读与冲突规则：向 `x` 赋值报 `action.immutable`，调用 `x` 报 `call.unknown`，与字段、注入名称、外层循环名称或外层模式名称重名报 `name.duplicate`（与外层模式名称重名的循环名称或回调参数同样如此）；`x` 可在分支主体内任意位置读取（包括嵌套控制流、标签、参数、模板、`prop` 参数、动作块、插槽内容与条件 `.use(...)` 的条件），但不能在字段初始化表达式中读取。
  - **身份与暂存。** 与普通分支一样，模式分支不增加布局节点，也不增加快照路径步长；绑定的值本身不计入组件实例身份或按钮按压身份（不同于 `for` 键，而内层 `for` 循环的键仍正常计入）。只要该分支保持选中，改变其所持有的值会保持存活实例与按钮按压有效，并更新 `x` 与读取它的 `prop`；在 `some` 与 `none` 之间切换时按普通分支规则创建或分离实例。模式绑定的值随构帧暂存、随提交生效，并按循环绑定的方式保留。
- **循环。** `for item in list { ... }` 或 `for item, index in list { ... }`，在 `{` 之前均可选跟 `key expr`。循环按列表顺序为每个元素渲染一次主体。
  - 列表表达式的类型必须是 `list<T>`（否则在表达式处报 `type.mismatch`）。该位置没有期望类型，因此列表字面量自行推导元素类型，空的 `[]` 报 `type.inference`。
  - `item` 获得元素类型 `T`，可选的 `index` 获得类型 `int`。
- **键。** 可选的 `key` 表达式类型必须是 `int` 或 `string`（否则在键表达式处报 `type.mismatch`）。它可以读取 `item`、组件字段和外层循环变量；当前循环自身的 `index` 在 `key` 中不在作用域内（`name.undefined`）。
  - 未写 `key` 时，元素从零开始的 `int` 索引即为其键。
  - 单次求值中若有两个元素产生相同的键，当前帧会以 ``duplicate key `K` in `for` `` 失败（`int` 键按十进制格式；`string` 键按 Rust 转义引号字符串格式化，超过 64 个 Unicode 标量值时截断为前 64 个标量值并附加 `…`）。
- **渲染与求值。** 控制流节点不增加布局节点，也不增加快照路径步长，其输出按顺序拼接在兄弟节点之间。条件、列表与键在每次构帧时基于当前状态求值。
- **循环名称。**
  - `item` 和 `index` 在循环体内都是只读的：向其赋值在目标处报 `action.immutable`（在 `on_click` 块和回调块中均如此），将其作为调用语句的被调方报 `call.unknown`。
  - 若循环名称与同一 `for` 的另一个名称（如 `for x, x`）、组件字段或外层循环名称重复，则在重复的名称处报 `name.duplicate` 且不再重新绑定，因此循环体内的引用解析到先前的绑定（若先前绑定具有其他类型，后续仍可能产生类型错误）。
  - 回调参数与外层循环名称重复时，在该参数处报 `name.duplicate`。
  - 循环名称在其 `for` 主体内的任意位置均可读，包括嵌套控制流、元素标签与参数、字符串模板、组件 `prop` 参数、`on_click` 与回调块、条件 `.use(...)` 的条件，以及写在循环体内的插槽内容。字段初始化表达式不能读取循环名称。
- **未知类型。** 若条件、列表或键表达式在类型检查中已经失败，不再为该表达式产生额外诊断。若 `for` 的列表类型未知，`item` 也获得未知类型，因此其使用处不会级联报错。
- **出口与提供者。** `if` 分支内的插槽出口是合法的，并在整个视图范围内共用同一插槽名最多一个出口的规则（`slot.duplicate`）。`for` 循环体内的出口（包括循环体内调用所传内容中的转发出口）报 `slot.context`，不计入 `slot.duplicate`，同时仍向调用方声明该插槽。位于调用子块内 `if` 或 `for` 中的 `slot(name) { ... }` 提供者报 `slot.context`。

下面的示例综合展示了 `if`/`else if`/`else`、带键与不带键的 `for` 循环、作为循环变量名的上下文关键字 `key`、在表达式/模板/`prop`/回调中读取循环名称，以及 `if` 分支中的插槽出口（`weft check` 通过）：

<!-- check: ok -->
```weft
record Todo { id: int, title: string = "" }

component RowItem {
    prop label: string
    prop scale: float = 1.0
    prop on_pick: action(int)
    view {
        Button(label, on_click: { on_pick(1) })
    }
}

component Guard {
    prop show: bool = true
    view {
        Column {
            if show { slot } else { Text("Hidden") }
        }
    }
}

component ControlFlow {
    state mode: int = 0
    state todos: list<Todo> = []
    state chosen: int = 0
    view {
        Column {
            if mode == 0 {
                Text("Zero")
            } else if mode == 1 {
                Text("One")
            } else {
                Text("Other")
            }
            Guard(show: mode == 0) {
                for key, idx in todos key key.id {
                    RowItem(
                        label: "{idx}: {mode}",
                        scale: idx,
                        on_pick: |delta| { chosen = key.id + idx + delta }
                    )
                }
            }
        }
    }
}
```

下面的示例触发了多项控制流诊断：非 `bool` 条件（`type.mismatch`）、在 `key` 中读取 `index`（`name.undefined`）、重复循环名称（`name.duplicate`）、向循环名称赋值（`action.immutable`）以及 `for` 循环体内的插槽出口（`slot.context`）：

<!-- check: action.immutable name.duplicate name.undefined slot.context type.mismatch -->
```weft
component BadControlFlow {
    state items: list<int> = [1, 2]
    view {
        Column {
            if 1 { Text("bad cond") }
            for item, idx in items key idx {
                Button("{item}", on_click: { item = 0 })
                slot
            }
            for x, x in items { Text("{x}") }
        }
    }
}
```

### 实例身份与热重载

每个存活的组件实例都拥有与程序世代无关的身份，既用于在动态构帧间保留状态，也用于在 `weft dev` 热重载时匹配实例：

- 根实例由规范入口路径和根组件名称标识。
- 其余每个实例由其渲染父实例的身份、调用点以及包裹该调用的 `for` 循环键（从外到内）共同标识：词法所属组件的定义文件与名称、被调组件的定义文件与名称、该调用在所属组件中对同一被调组件的所有调用（跨分支、循环体与插槽内容）里按源码顺序从零开始的位置序号，以及词法所属组件视图中包裹该调用的各层 `for` 键值（对于写在循环内的插槽内容，为提供者调用的外层键后接插槽内容内部的循环键）。
- **存活、分离与重连。** 只要实例身份仍在渲染中，该实例就保持存活并保留状态，因此组件状态跟随键移动（无 `key` 循环中跟随索引）。若存活项的键不变但元素值发生变化，其循环绑定及读取这些绑定的 `prop` 会同步更新。当某个身份不再出现时，对应实例进入分离状态：它会继续存活并处理上一已提交帧的输入，直到不再包含它的新帧被提交后才销毁其响应式作用域；若在提交前该身份重新出现，则会带着原有状态重新连接。从未被提交过就被移除的实例会直接销毁。
- **热重载。** 在 `weft dev` 中，候选世代会迁移实例身份、字段名、`state` 种类及解析类型全部匹配的每个 `state` 字段，并在实例间保持分配共享。父实例的状态会在求值其视图之前完成迁移，因此决定哪些子实例存在的条件、列表和键读取的是迁移后的状态。
- **含循环时的位置顺移。** 由于调用点按被调组件分位置编号，在同一所属组件中向已有的 `C` 调用之前插入新的 `C` 调用会顺移后续序号；新实例仅在完整身份（含渲染父实例与循环键）仍然匹配时才接管旧状态：
  - 当发生顺移的调用共享同一渲染父实例与外层循环时，新插入的调用接管第一个旧实例的状态，后续每个调用依次接管前一个调用的状态，只有最后一个调用重新初始化。
  - 否则身份不再匹配：在 `for k in [1, 2] key k { C() }` 之前插入 `C()` 时，新插入的调用得到旧循环调用的序号但不带键，循环中的调用得到新序号并带键，因此三个实例全部重新初始化。
  - 指向其他组件的调用不受影响；若导入被改绑到其他文件，调用点随之改变，对应实例会重新初始化。
- 若候选世代在记录默认值、上下文默认值、任意组件初始化表达式或首帧准备中失败，则丢弃该候选世代并保持当前世代继续响应交互。

### 帧准备与输入

- **暂存构帧与热重载。** 构帧会以暂存方式协调实例树并更新循环绑定，同时暂存焦点丢失（聚焦出现消失时）、编辑文本刷新（以及由此导致的组合输入取消）、水平文本偏移调整、滚动偏移钳制与滚入视口。只有成功提交帧（`FrameStatus::Rendered`）时才会连同新命中表和滚动视图一并提交。未提交或失败的帧（例如重复键）会销毁暂存实例，保持已有存活实例、循环绑定、命中表、焦点、编辑状态与滚动偏移不变（待执行的滚入视口请求会留待下一次提交帧），此前动作写入的状态保持生效。提交热重载会清除焦点、编辑状态、所有滚动偏移以及待执行的滚入视口请求；被拒绝的重载保留它们。
- **焦点与顺序。** 已提交帧中渲染出的每一个 `Button` 和 `TextInput` 出现都可以获得焦点，包括被 `ScrollView` 或带 `clip` 的元素裁剪到视野之外的出现；同一时刻最多只有一个出现持有焦点。焦点按出现标识记录（程序世代、所属实例句柄、词法元素节点及外层循环键），因此焦点会跟随移动的带键条目，并在不再包含该出现的已提交帧上清除。同一 `if`/`else` 节点两个分支中的两个按钮是不同的出现：用键盘激活其中一个并因此切换分支时，焦点会被清除，下一次 Tab 从第一个出现开始。若一个控件只改变标签或样式，请写成单个元素，配合条件表达式（第六节）与条件 `.use(...)`（第九节），就像 Todo 示例的任务切换按钮那样，这样焦点会保留。焦点顺序即绘制顺序（已渲染元素树的前序遍历，与快照索引顺序一致）。Tab 与 Shift+Tab 分别将焦点移向下一个或上一个出现并循环首尾（当前无焦点时，Tab 聚焦第一个、Shift+Tab 聚焦最后一个；无可聚焦出现时两者均无操作）。聚焦出现紧随自身绘制指令之后绘制一条宽 2 逻辑像素的 `StrokeRoundedRect` 焦点环：颜色取其活动主题的 `accent`，在边框盒四边各向外扩 3 逻辑像素，圆角半径为 `元素圆角 + 3`（元素圆角为 `0` 时为 `0`），并受外层滚动视图与带 `clip` 的元素裁剪。窗口失焦或重获焦点不改变 Weft 的焦点。
- **键盘输入。** 宿主向引擎传递每次按键按下事件，包含逻辑键、文本、修饰键状态与重复标记（忽略按键释放及窗口获得焦点时的合成按键）。待提交 DPI 变化期间不会挂起按键。
  - **Tab / Shift+Tab：** 移动焦点（按住重复时持续触发）。
  - **Enter：** 激活聚焦的 `Button`（`on_click`）或提交聚焦的 `TextInput`（`on_submit`）；重复按键或缺少对应动作时无操作。
  - **Space：** 激活聚焦的 `Button`（不响应重复），或在聚焦的 `TextInput` 中插入按键文本（按住重复时持续触发）。
  - **Escape：** 有焦点时清除焦点并消费该按键（重复按下亦忽略且仍被消费）。无焦点时的首次 Escape 不被消费；启用 `exit_on_escape` 时（`weft run` 与 `weft dev` 开启该项），未被消费的 Escape 关闭窗口。
  - **Left、Right、Home、End：** 在聚焦的 `TextInput` 中移动光标（按住重复时持续触发）。
  - **Backspace、Delete：** 在聚焦的 `TextInput` 中删除相邻的一个 Unicode 标量值（按住重复时持续触发）。
  - **其他带文本的按键：** 在聚焦的 `TextInput` 中插入文本（按住重复时持续触发），但按住 Super、或按住 Ctrl 且未按 Alt 时不插入（屏蔽 Ctrl+A/Cmd+A 等快捷键，同时保留 AltGr、Windows 的 Ctrl+Alt 形式及 macOS 的 Option）。
  - **IME 接管的按键：** 平台标记为由 IME 处理的按键（`NamedKey::Process`）以及存在可见 IME 预编辑文本期间的所有按键（包括 Escape）都会被消费且不执行其他操作。
  - **其他按键**（包括 Up、Down、Page Up、Page Down）无操作。键盘激活按与点击相同的方式作为外层动作执行聚焦出现的动作，携带已提交帧展示的循环绑定，并遵循相同的动作预算、错误报告与宿主事件投递规则。
- **编辑与刷新。** 聚焦的 `TextInput` 维护一份编辑状态：编辑文本、位于 Unicode 标量值之间的光标位置（`0..=len`，不按字素簇切分）、可选的 IME 组合状态以及水平文本偏移。输入框的**当前值**是指在作者实例中结合已提交帧展示的循环与模式绑定即时求值其值表达式得到的结果（求值失败时作为动作错误报告，并回退到上一已提交帧求得的值）。**刷新**将目标值与编辑文本比较：若不同，则用目标值替换编辑文本、将光标移至末尾并取消未决的组合输入。获得焦点时以当前值初始化编辑文本（光标在末尾）；每次编辑、按压以及组合开始前都会先以当前值刷新；已提交帧以本帧求得的值刷新。插入操作先剔除 Unicode `Cc` 类控制字符（剔除后为空则不产生编辑）；位于开头时的 Backspace 与位于末尾时的 Delete 亦不产生编辑。每次编辑先在不复制文本的前提下计算提议字符串的 UTF-8 字节长度（超过 1 MiB 则忽略该编辑），然后以提议文本作为参数调用一次 `on_change` 外层动作，并将编辑文本与光标更新为提议结果，直至下一次刷新确认或覆盖它（未设置 `on_change` 时忽略编辑，但光标仍可移动）。强制换行符（U+000A–U+000D、U+0085、U+2028、U+2029）在单行显示文本中映射为空格，而回调与快照保留原始文本。每次构帧会调整水平文本偏移，使光标（或在无光标的组合输入期间取预编辑末尾）保持在 `[0, max(0, w - 2)]` 内，再将其钳制到 `[0, max(0, e + 2 - w)]`（`w` 为内容盒宽度，`e` 为显示行视觉宽度）。
- **IME。** 宿主精确地在有 `TextInput` 获得焦点期间启用平台 IME（`set_ime_allowed`）。带文本的预编辑事件在组合开始前先刷新编辑文本，再开启或更新组合；预编辑文本在光标处行内显示，并在行盒底部以 `color` 绘制 1 逻辑像素高的下划线，不写入编辑文本。经校验的字节光标区间将光标绘于区间起点（无效或缺失光标时不绘制光标）。空预编辑清除预编辑文本但保持组合开启，以便随后的提交插入同一输入框；在预编辑为空时按普通键会结束组合并照常响应。`Commit` 先刷新，再将文本作为一次编辑插入并结束组合（组合之外的提交同样直接插入）。焦点变更、点击聚焦输入框、刷新替换编辑文本（包括提交前的刷新）或提交热重载都会取消未决组合，请求宿主结束平台组合（先关闭 IME，若仍有输入框聚焦再重新开启），并进入**排空（drain）**阶段丢弃后续提交，直到有带文本的预编辑到达，或在排空期间先收到 `Enabled` 再收到 `Disabled` 为止。`Enabled` 与 `Disabled` 结束组合。在平台 IME 处于启用状态期间，宿主会在收到 `Enabled` 时以及每次已提交帧的光标区域或已提交缩放因子变化后发送 IME 光标区域——一个宽 2 逻辑像素、与行盒同高的锚点矩形（显示占位符时位于内容盒左缘，无光标组合时位于预编辑末尾，否则位于绘制光标处），叠加文本与滚动偏移并按普通矩形与输入框内容盒、外层滚动视口及外层带 `clip` 的元素求交裁剪。
- **循环动作。** 写在循环体内的元素动作（`on_click`、`on_change`、`on_submit`）读取已提交帧所展示的循环值，并在执行时读取当前状态。
- **按压与指针光标。** 在未因待提交 DPI 变化而挂起点击期间，左键按下仅命中指针既在其命中矩形内又在所有外层 `ScrollView` 圆角视口以及所有外层带 `clip` 元素的圆角边框盒内的目标：
  - 命中 `TextInput` 时聚焦该输入框（若已聚焦则取消未决组合并刷新），并通过宿主的文本查询将光标置于最接近按压位置的标量边界（文本为空、超过 512 KiB 或查询无结果时跳过）；
  - 命中 `Button` 时保持当前焦点不变，并记录该按钮出现标识（程序世代、所属实例句柄、词法按钮节点及外层循环键），仅当释放时在当前帧中命中同一出现标识才触发 `on_click`（因此带键循环在按下与释放之间重排列表绝不会误触发其他项，而无键循环以索引为键）；
  - 未命中任何目标时清除焦点。
  指针悬停在 `TextInput` 上时显示文本光标，在 `Button` 上时显示手形指针光标，其余区域显示默认光标。
- **滚轮与滚入视口。** 鼠标滚轮事件先投递给指针下方最顶层的 `ScrollView`（按绘制顺序最后一个，并经其圆角视口以及所有外层滚动视图与 `clip` 测试）。若该视图无法沿滚轮方向继续移动，事件沿外层滚动视图链向外传递；第一个可移动的视图消费整个增量（按上一已提交帧的范围钳制），剩余部分丢弃。`LineDelta` 每行滚动 `48 × y` 逻辑像素，`PixelDelta` 滚动 `y / scale_factor` 逻辑像素；正 `y` 使内容下移（减小偏移）。水平增量、零或非有限 `y`、指针在窗口外以及待提交 DPI 变化期间均无操作。滚动触发重绘后，下一帧按指针位置重新计算悬停状态。通过 Tab 或 Shift+Tab 移动焦点会为该出现登记一次滚入视口请求（后续 Tab 覆盖之；被处理的左键按压无论命中何处都会取消之，清除焦点的 Escape 亦然，而 DPI 变更待定期间的按压、重复的 Escape 以及被显示中的预编辑消耗的 Escape 不影响之；下一次提交的帧消费之，且仅当该出现仍存在并持有焦点时才执行）。构帧时从最内层滚动视图向外依次调整，以最小位移将该出现的边框盒在竖直方向各外扩 4 逻辑像素（为焦点环留出空间）后移入视口（高于视口的盒与视口顶部对齐）。按压从不触发滚入视口。

### 上下文

上下文在已渲染的组件子树中向下共享响应式值，无需通过中间层的 `prop` 逐级传递。

- **声明。** 在文件顶层使用 `context name: type` 或 `context name: type = default` 声明上下文；`pub context` 使其可被其他文件导入（第四节）。
  - 类型标注必填，并遵循字段标注规则（`type.unknown`、`type.depth`）。`action` 类型报 `action.context`。
  - 可选的默认值是常量表达式，按记录字段默认值的方式以上下文类型作为期望类型进行检查（`int` 会转换为 `float`，列表字面量遵循相应规则，其他不匹配报 `type.mismatch`，引用可见主题以外的任何名称均报 `name.undefined`；`context fallback: theme = dark` 是合法的）。
  - 省略默认值时，上下文类型必须具有默认值；否则在声明处报 `field.initializer`。
- **默认值。** 引擎在每个程序世代创建任何组件实例之前、记录默认值求值之后，对每个上下文的默认值求值一次（从未使用的上下文也不例外）。默认值可以构造依赖记录默认值的记录。已保存的默认值属于程序世代：求值时计入世代的保留值预算，实例保留基于其构建的值时共享其分配，不重复计费。默认值求值失败会以 ``default of context `NAME` failed: ...`` 中止实例化，使 `weft run` 与 `weft snapshot` 在首帧之前失败，并在 `weft dev` 热重载时保持当前世代继续响应交互。
- **提供。** 组件内的 `provide name = expr` 向渲染在其下方的实例为 `name` 提供响应式值。
  - `name` 在当前文件声明或导入的上下文中解析，绝不在字段中解析（指向字段、记录、样式、组件或未知名称均报 `name.undefined`）。
  - `expr` 以上下文类型作为期望类型进行检查，可以读取组件的任意字段（包括 `derived` 和 `inject` 字段）。
  - 同一组件对同一上下文写两条 `provide` 会在第二个名称处报 `name.duplicate`。`provide` 不声明字段名，因此组件字段可以与上下文同名，`provide theme = theme` 读取的是该字段。
- **注入。** `inject name` 声明一个名为 `name`、类型为该上下文类型的只读字段。
  - `name` 按与 `provide` 相同的规则解析。与其他字段重名（包括两次 `inject` 同一上下文）会在声明处报 `name.duplicate`。
  - 注入字段可在视图、`derived` 字段、动作块和 `provide` 表达式中读取，视图与 `derived` 字段像依赖其他字段一样依赖它。`prop` 和 `state` 的初始化表达式不能读取注入字段（`name.undefined`）。
  - 向注入字段赋值报 `action.immutable`，将其作为语句调用报 `call.unknown`。与其重名的循环变量或回调参数报 `name.duplicate`。
  - 当上下文名称未解析或该上下文具有未知类型时，注入字段获得未知类型，从而避免其使用处级联报错；对于目标未解析的 `provide`，其表达式仍在无期望类型的情况下接受检查。
- **解析与自排除。** 实例创建时，每个注入字段解析到最近的渲染祖先（不含实例自身）中提供了该上下文的提供者；若不存在，则解析到已保存的默认值。由于组件不看到自身的 `provide`，它可以同时书写 `inject depth` 与 `provide depth = depth + 1`，在每一嵌套层递增值。解析得到的提供者在实例整个生命周期内不再改变。
- **插槽与转发。** 由于解析沿渲染祖先而非词法调用方进行：
  - 若注入的 `theme` 为 `"light"` 的调用方书写 `Panel { Text(theme) Consumer() }`，其中 `Panel` 提供 `theme = "dark"` 且 `Consumer` 声明 `inject theme`，则 `Text(theme)` 显示 `"light"`（在调用方词法作用域内解析），而 `Consumer` 在渲染祖先中找到 `Panel` 并获得 `"dark"`。
  - 对于转发的插槽内容，若 `App` 将 `Consumer()` 传给提供 `"from-A"` 的 `A`，而 `A` 的视图为 `B { slot }`（其中 `B` 提供 `"from-B"` 并渲染 `slot`），则 `Consumer` 的渲染父实例是 `B`，渲染祖先依次为 `B`、`A` 与 `App`，因此 `Consumer` 看到 `"from-B"`。
- **响应性与热重载。** 每条 `provide` 都是提供者实例作用域中的 memo，注入字段直接读取该 memo（共享其分配，不额外计费）。更新提供者的状态会传播到注入字段，且同一响应式批处理中后续的读取（例如 `{ change(), seen = theme }`，其中 `change` 写入提供者的状态）会立即观测到新值。在 `weft dev` 中，注入字段不迁移；候选世代会重建默认值与 `provide` memo 并重新解析注入，而兼容的 `state` 字段照常迁移。
- **同一性。** 上下文由其定义文件与名称共同标识：两个各自声明 `theme` 的文件定义的是互不干扰的两个不同上下文。

下面的示例声明了两个上下文（一个带默认值，一个使用类型默认值），演示了插槽内容作用域与自排除深度递增，并在 `derived` 字段中读取注入字段（`weft check` 通过）：

<!-- check: ok -->
```weft
context theme: string = "light"
context depth: int

component Panel {
    provide theme = "dark"
    view { Column { slot } }
}

component Level {
    inject depth
    provide depth = depth + 1
    view { Column { Text("Level {depth}") slot } }
}

component Consumer {
    inject theme
    inject depth
    derived summary = "{theme}@{depth}"
    view { Text(summary) }
}

component App {
    inject theme
    view {
        Column {
            Panel {
                Text(theme)
                Consumer()
            }
            Level {
                Level { Consumer() }
            }
        }
    }
}
```

下面的示例触发了多项上下文诊断：缺少默认值的记录类型（`field.initializer`）、`action` 上下文（`action.context`）、在 `state` 初始化表达式中读取注入字段（`name.undefined`）、重复且类型错误的 `provide`（`name.duplicate`、`type.mismatch`）、提供未知上下文（`name.undefined`）以及向注入字段赋值（`action.immutable`）：

<!-- check: action.context action.immutable field.initializer name.duplicate name.undefined name.undefined type.mismatch -->
```weft
record Req { id: int }
context req: Req
context cb: action
context theme: string = "light"

component BadContext {
    inject theme
    state copy: string = theme
    provide theme = "dark"
    provide theme = 1
    provide unknown = "x"
    view { Button(theme, on_click: { theme = "blue" }) }
}
```

### 生命周期

组件可以声明 `on_mount` 和 `on_unmount` 钩子成员：`on_mount { ... }` 与 `on_unmount { ... }`。

- **声明钩子。** 每个组件最多可声明一个 `on_mount` 钩子和一个 `on_unmount` 钩子；同类第二个钩子在其关键字处报 `name.duplicate`。钩子是不带参数的动作块（第十节）：声明了参数的参数列表会在参数列表处报 `type.mismatch`，而省略参数列表、`||` 和 `| |` 均表示零参数且合法。钩子不声明名称，因此类似 `prop on_mount: action` 的字段可与 `on_mount` 钩子共存。钩子可以向 `state` 字段赋值、读取组件的任意字段（包括 `derived` 与 `inject` 字段），并调用回调 `prop`（同样适用 `action.immutable` 与 `call.unknown`）。
- **成员关系与触发时机。** 只要实例属于其所在程序世代上一已提交帧的实例树，该实例即处于已挂载状态，无论其是否渲染任何内置元素。
  - `on_mount` 在包含该实例的首帧提交之后运行（根实例也如此，因此首帧显示的是 `on_mount` 执行前的状态）。
  - `on_unmount` 在不再包含该实例的首帧提交之后、销毁其响应式作用域之前运行。
  - 被放弃或失败的构帧不运行任何钩子：放弃构帧时，其中创建的暂存实例会直接销毁而不运行钩子，未被该构帧触达的实例保持已挂载状态（因此，已分离的实例若在上一已提交帧上响应了点击并在下次提交前重新连接，则不运行任何钩子）。程序退出时不运行任何钩子。
- **顺序。** 每次帧提交后，先按上一已提交树的顺序运行所有被移除实例的 `on_unmount` 钩子，再按新提交树的顺序运行所有新加入实例的 `on_mount` 钩子。两趟遍历均遵循先子后父、兄弟按渲染顺序（根实例最后挂载）。
- **存活期。** 单次提交移除的所有实例会一直保持存活，直到该次提交的全部 `on_unmount` 钩子执行完毕，因此被移除子实例的 `on_unmount` 钩子可以调用已移除父实例编写的回调，或读取该父实例提供的上下文。全部卸载钩子完成后，再销毁这些被移除实例及其响应式作用域。
- **批处理与错误。** 每个钩子在无未决构帧的状态下，以各自独立的响应式批处理和独立的单次动作回调调用预算（第十节）运行。若钩子中的某条语句失败，该钩子在失败语句处中止并保留此前已生效的写入，协调器输出 `action error: ...`，该次提交的其余钩子仍继续运行。
- **重绘。** 若一次提交中任意钩子执行了状态赋值（包括写入相同值，或在失败语句之前完成的写入），引擎会自动请求绘制新帧，无需等待用户输入。因此，视图为 `if shown { Text("ready") }` 且在 `on_mount` 中设置 `shown = true` 的子组件会在下一帧自动显示 `ready`。若没有任何钩子写入状态，钩子本身不触发重绘。
- **热重载。** 在 `weft dev` 中，若候选世代中某个实例的身份已存在于旧世代的上一已提交树中，候选提交时不运行其 `on_mount`。编辑新增的身份在候选提交后挂载；编辑移除的身份随旧世代直接丢弃，不运行 `on_unmount`。在同组件既有调用之前插入新调用（导致位置序号顺移）时，钩子跟随身份，因此只有新增的身份（当渲染父实例与外层循环相同时即最后一个顺移后的调用）会挂载。失败或未提交的重载候选不运行任何钩子。
- **快照。** `weft snapshot` 仅准备一帧而不提交，不运行任何钩子。

下面的示例声明了 `on_mount`（更新 `shown` 使 `ready` 在下一帧渲染，并调用回调 `prop`）和带空参数列表 `||` 的 `on_unmount`（`weft check` 通过）：

<!-- check: ok -->
```weft
component Panel {
    prop title: string
    prop on_log: action(string)
    state shown: bool = false
    on_mount {
        shown = true
        on_log("mount:{title}")
    }
    on_unmount || {
        on_log("unmount:{title}")
    }
    view {
        if shown {
            Text("ready: {title}")
        }
    }
}

component Lifecycle {
    state visible: bool = true
    state log: list<string> = []
    view {
        Column {
            if visible {
                Panel(title: "Item", on_log: |entry| { log = log.append(entry) })
            }
            Button("Toggle", on_click: { visible = !visible })
        }
    }
}
```

下面的示例触发了多项生命周期诊断：钩子带参数（`type.mismatch`）、向 `prop` 赋值（`action.immutable`）、重复的 `on_mount` 钩子（`name.duplicate`）以及调用非回调字段（`call.unknown`）：

<!-- check: action.immutable call.unknown name.duplicate type.mismatch -->
```weft
component BadHooks {
    prop title: string = "hi"
    state count: int = 0
    on_mount |x| { title = "next" }
    on_mount { count() }
    view { Text("{title} {count}") }
}
```

### 组件循环

每次组件调用都会从其词法所属组件（源码包含该调用的组件，写在分支、循环体与插槽内容中的调用也算）向被调组件添加一条有向边。环上的每个组件（包括自调用）都在其名称处报一次 `component.cycle`。

在插槽内容中嵌套调用同一个组件（例如写在 `App` 中的 `Panel { Panel { Text("x") } }`）只会添加两条从 `App` 到 `Panel` 的边，不构成循环。跨文件的组件循环必然意味着导入循环，此时只报 `module.cycle`。

下面的示例展示了带期望类型 `prop` 参数、带类型化参数的回调块、回调转发、默认与命名插槽以及插槽转发的组件组合（`weft check` 通过）：

<!-- check: ok -->
```weft
component Panel {
    prop title: string
    prop scale: float = 1.0
    prop on_pick: action(int, string)
    prop on_done: action
    view {
        Column {
            Text(title)
            slot
            slot(footer)
            Button("Pick", on_click: { on_pick(1, title) })
            Button("Done", on_click: on_done)
        }
    }
}

component Wrapper {
    prop on_finish: action
    prop on_ratio: action(float)
    state picked: int = 0
    state msg: string = ""
    view {
        Panel(
            title: "Demo",
            scale: 7 / 2,
            on_pick: |id, label| {
                picked = id
                msg = "{label}: {id}"
                on_ratio(id)
            },
            on_done: on_finish
        ) {
            slot
            slot(footer) {
                slot(footer)
                Text(msg)
            }
        }
    }
}

component App {
    view {
        Wrapper {
            Text("Body")
            slot(footer) { Text("Footer") }
        }
    }
}
```

下面的示例在组件调用上触发了 `element.arity`、`argument.unsupported`、`prop.missing` 和 `style.target`：

<!-- check: argument.unsupported element.arity prop.missing style.target -->
```weft
record Req { id: int }

component Child {
    prop req: Req
    state internal: int = 0
    view { Text("{internal}") }
}

component BadCalls {
    view {
        Column {
            Child(1, internal: 2).padding(4)
        }
    }
}
```

下面的示例触发了 `element.children`、`slot.unknown`、`slot.duplicate` 和 `slot.context`：

<!-- check: element.children slot.context slot.duplicate slot.unknown -->
```weft
component Plain { view { Text("plain") } }
component Named { view { Column { slot(footer) } } }

component BadSlots {
    view {
        Column {
            Plain { Text("unexpected") }
            Named {
                slot(header) { Text("unknown") }
                slot(footer) { Text("one") }
                slot(footer) { Text("two") }
            }
            slot(outside) { Text("bad context") }
        }
    }
}
```

下面的示例通过插槽内容构成了两个组件之间的循环（环上每个成员各报一条 `component.cycle`），并声明了一个名为 `slot` 的组件（`name.duplicate`）：

<!-- check: component.cycle component.cycle name.duplicate -->
```weft
component Panel { view { Column { slot } } }
component A { view { Panel { B() } } }
component B { view { Panel { A() } } }
component slot { view { Text("x") } }
```

### 主题成员

组件最多可声明一个响应式主题成员 `theme = expr`（同一组件中出现第二个主题成员报 `name.duplicate`）。

- `expr` 以 `theme` 作为期望类型进行检查（`type.mismatch`），可以像 `provide` 表达式一样读取组件的任意字段（`prop`、`state`、`derived` 和 `inject` 字段）。
- **活动主题继承。** 每个组件实例都拥有一个活动主题：若自身声明了 `theme` 成员则取其当前值，否则继承其渲染父实例的活动主题；没有主题成员的根实例使用内置主题。每个元素都在渲染它的实例的活动主题下解析令牌引用与视觉默认值（插槽内容使用渲染该出口的实例的活动主题）。
- **窗口背景。** 窗口清屏颜色取自根实例活动主题的 `window_bg` 令牌。
- **实时切换。** 当 `theme` 成员的值发生变化时，下一次构帧会在各元素的新活动主题下重新解析每一处令牌引用与令牌默认值（包括 `gap`、`button_padding`、`font_size` 以及引用数值令牌的弹性边界等布局令牌）。切换主题本身不创建也不销毁任何组件实例，并保留所有状态；自带 `theme` 成员的嵌套组件保留其自身主题，而读取该主题状态的 `if` 条件或 `for` 列表则照常更新。

### 布局与文本换行

每个元素都是其父 `Column` 或 `Row` 的弹性项，每个视图根元素都是窗口居中根 `Column` 的弹性项。尺寸计算遵循 Taffy 0.16 实现的 CSS Flexbox 规则，不将弹性项折行到多行。`border` 绘制在盒模型内部，不占用布局空间。

| 规则 | 行为 |
| --- | --- |
| **基础尺寸** | 在 `Column` 中取 `height`，在 `Row` 中取 `width`；未设时取该项沿主轴的内容尺寸（`flex-basis: auto`），且绝不小于主轴方向内边距。 |
| **伸展（`grow`）** | 主轴剩余空间按各项的 `grow` 系数比例分配。当系数之和小于 1 时，各项只分得该比例的剩余空间（存在非零 `gap` 时，Taffy 0.16 会从按比例分得的空间中再减一次该行总间距；无间距时与 CSS 一致）。 |
| **收缩（`shrink`）** | 主轴溢出按各项的 `shrink` 与内部基础尺寸（基础尺寸减去主轴内边距）之积的比例分摊吸收。 |
| **自动最小尺寸** | 在 `Row` 中未设 `min_width` 或在 `Column` 中未设 `min_height` 时，弹性项沿主轴不会收缩到小于其最小内容尺寸（受其自身 `width`/`height` 与 `max_width`/`max_height` 上限约束）。显式设置 `min_width: 0`（或 `min_height: 0`）可允许其收缩到最小内容尺寸以下。 |
| **尺寸边界** | `min_width`、`max_width`、`min_height` 与 `max_height` 在应用 `width`、`height`、`grow`、`shrink` 与 `align: stretch` 之后对两个轴的边框盒尺寸进行钳制。当最小值大于最大值时，最小值优先。 |
| **交叉轴与自由空间** | `align` 控制交叉轴排布；未被拉伸的标签采用适应内容宽度（fit-content）。没有任何子项伸展时，子元素在主轴上居中。将 `width: 0` 与 `grow: 1` 组合可使多项均分自由空间（按水平内边距调整），或让单项填满行内剩余空间而不撑宽自动宽度的父容器。 |

- **按内容决定宽度的 `Row`。** 未设置 `width` 且父容器仅提供可用宽度（而非拉伸它）的 `Row`（例如视图根元素，或 `align` 不为 `stretch` 的 `Column` 的子元素）会按其子项基础尺寸、间距与内边距之和确定宽度（不小于自身的 `min_width`），即便可用宽度更小也不会令子项收缩（其中的标签只有自身设置了 `width` 或 `max_width` 才会换行）。当 `Row` 设置了 `width` 或 `max_width`、被 `Column(align: stretch)` 拉伸，或在外部 `Row` 中参与弹性伸缩时，它处于有界宽度内；子项放不下时可以收缩，其中的标签可以换行，而 `shrink: 0` 的子项保持基础尺寸。
- **标签宽高计算。** `Text` 与 `Button` 标签在单趟 Taffy 布局期间直接完成测量（无需布局后二次换行或二次布局）：
  - 当布局固定了标签的边框盒宽度（经由 `width`、`align: stretch` 或在 `Row` 中弹性伸缩）时，其内容宽度即该边框盒的内容宽度。
  - 否则，其内容宽度为 `min(自然宽度, max(最小内容宽度, 可用宽度))`（或在祖先测量自身最小/最大内容尺寸时分别为最小内容宽度 / 自然宽度），再受标签自身转换为内容盒后的 `min_width` 与 `max_width` 钳制（因此标签的 `max_width` 也会限制其在 `Row` 中由内容决定的基础尺寸，除非其 `min_width` 或水平内边距更大）。
  - 内容高度为文本在该内容宽度下的换行高度（当内容宽度不小于自然宽度时等于自然高度）。`height` 设定首选高度，但在 `Column` 中未设 `min_height` 时自动最小尺寸仍使用换行后的内容高度。
- **断行与绘制。** 系统文本引擎采用 Parley 默认断行规则，不会在单词中间断开；宽于容器的单个长词会溢出并按取整后的内容矩形裁剪。绘制命令接收每个标签最终的未取整内容宽度（`DrawText::wrap_width`），因此布局盒像素取整不会新增、消除或移动换行点。排版后的文本在某一轴上放得下其盒子时，裁剪区域在该轴两侧各向外扩一个逻辑像素，使取整后的字体度量和字形悬出部分不被切掉。
- **`TextInput` 布局。** 无论文本内容如何，`TextInput` 都按固定内容尺寸的叶子节点布局：宽 `10 × size` 逻辑像素、高 `ceil(1.25 × size)` 逻辑像素，再加上内边距。其自动最小尺寸遵循 RFC 0009（沿父容器主轴取最小内容尺寸，受自身 `width`/`height` 与 `max_width`/`max_height` 上限约束，且不低于内边距），因此在 `Row` 中不会收缩到小于其内容宽度，除非显式设置了 `width`、`max_width` 或 `min_width(0)`。其单行显示文本在内容盒中垂直居中、按水平文本偏移平移并裁剪至内容盒（`DrawTextLine`）。
- **`ScrollView` 布局、视口与偏移。** `ScrollView` 像 `Column` 一样垂直堆叠子元素，但有两点区别：子元素从顶部起始排布（`justify-content: flex-start`），使溢出只发生在底部；同时它是 Taffy 滚动容器（双轴 `overflow: hidden`），因此双轴自动最小尺寸均为 `0`，可在有界父容器中收缩至小于其内容。
  - 与 CSS 一样，按内容定高的父容器会随内容撑大；因此夹在窗口与 `ScrollView` 之间的任何 `Column` 都需要设置 `min_height(0)` 或有界高度，使 `ScrollView` 获得有限高度并可滚动，而非被内容撑开。
  - **视口**是 `ScrollView` 带圆角半径的边框盒。边框不占用布局空间且绘制在滚动内容之下，内边距随子元素一起滚动。
  - 最大垂直偏移（**滚动范围**）取取整后 Taffy 布局的 `Layout::scroll_height()`（含底部内边距）。绘制帧时检查每个滚动范围：范围非有限或为负时，该帧失败（`weft snapshot` 不绘制，也不报告滚动范围）。
  - 每个 `ScrollView` 出现按出现标识保留位于 `[0, 范围]` 内的垂直偏移（每帧重新钳制；出现消失后遗忘；新出现从 `0` 开始）。绘制时先推入带圆角视口的 `PushClip`，将子元素向上平移取整到整逻辑像素的偏移量（嵌套偏移叠加），最后弹出 `PopClip`。命中测试按所有外层滚动视图的圆角视口以及带 [`clip`](#视觉效果) 的元素裁剪。

下面的示例在有界 `Column` 和 `Row` 中组合使用弹性边界、`grow` 与 `shrink`，使标签填满剩余空间并在窄屏下换行，同时按钮保持自身尺寸（`weft check` 通过）：

<!-- check: ok -->
```weft
component FlexWrap {
    view {
        Column(gap: 8, align: stretch).max_width(480).padding(16) {
            Row(gap: 8, align: center) {
                Text("A long title that grows to fill the row and wraps when narrow").grow(1).min_width(0)
                Button("Keep").shrink(0).min_height(28).max_height(48)
            }
        }
    }
}
```

### 默认值与节点路径

视觉默认值取自元素的活动主题（当没有任何祖先组件声明 `theme` 成员时为内置主题）。每个声明的主题对未写出的令牌均继承内置值：

| 令牌 | 类别 | 内置值 | 默认用于 |
| --- | --- | --- | --- |
| `window_bg` | 颜色 | `#181818` | 窗口背景（取自根实例的活动主题） |
| `text` | 颜色 | `#ffffff` | `Text` 与 `Button` 的标签颜色；`TextInput` 的文本、光标与预编辑下划线颜色 |
| `button_bg` | 颜色 | `#505050` | `Button` 常规背景（见下方优先级） |
| `button_hover_bg` | 颜色 | `#606060` | `Button` 悬停背景（见下方优先级） |
| `button_pressed_bg` | 颜色 | `#404040` | `Button` 悬停且按下背景（见下方优先级） |
| `surface` | 颜色 | `#242424` | `TextInput` 背景 |
| `muted` | 颜色 | `#a3a3a3` | `TextInput` 占位符颜色（M3c 不可单独样式化） |
| `accent` | 颜色 | `#3b82f6` | 焦点环描边颜色（宽 2 逻辑像素、外扩 3 像素） |
| `on_accent` | 颜色 | `#ffffff` | 无（供样式引用） |
| `border` | 颜色 | `#3a3a3a` | `TextInput` 默认边框颜色（宽度 `1`） |
| `danger` | 颜色 | `#ef4444` | 无（供样式引用） |
| `gap` | 数值 | `10` | 未设 `gap` 的 `Column`、`Row` 或 `ScrollView` 的 `gap` |
| `button_padding` | 数值 | `8` | `Button` 或 `TextInput` 在未设定方向上的 `padding_x` / `padding_y` |
| `font_size` | 数值 | `16` | 未设 `size` 的 `Text`、`Button` 或 `TextInput` 的字号 |
| `button_radius` | 数值 | `0` | 未设 `radius` 的 `Button` 或 `TextInput` 的圆角 `radius` |

`Button` 的实际背景按以下优先级选取：

1. 当指针位于按钮上方时（无论是否按下），若设置了 `hover_bg` 则取 `hover_bg`；
2. 若设置了 `bg` 则取 `bg`；
3. 否则取按钮活动主题中的令牌：悬停且按下时取 `button_pressed_bg`，仅悬停时取 `button_hover_bg`，其余情况取 `button_bg`。

其余默认值为固定规则，不属于主题令牌：

- 主轴：`Column` 与 `Row` 沿主轴居中对齐子元素；`ScrollView` 从顶部开始排布子元素（`flex-start`）；视图根元素在窗口中垂直堆叠并居中。
- `align`：`start`。
- 字重：`regular`（在 `TextInput` 上除非设置了 `bold`，否则为 `regular`）；标签文本对齐：`Text` 与 `Button` 居中，`TextInput` 为起始对齐单行。
- `TextInput` 默认边框宽度：`1` 逻辑像素（颜色取活动主题的 `border`）。
- `Column`、`Row`、`Text` 与 `ScrollView` 的内边距与圆角：`0` 逻辑像素。
- 弹性属性：`grow` 为 `0`，`shrink` 为 `1`，`min_width`、`max_width`、`min_height` 与 `max_height` 均未设置。

快照节点路径（如 `view[0].3.2`）索引已渲染的内置元素树（组件、`if`、`for` 和插槽不增加路径步长）。`weft snapshot` 索引会列出已渲染的元素树以及顶层 `window` 背景和主题；`--node` 报告每个节点的活动 `theme`、解析后的样式值与默认值；`--explain` 会穿透组件、控制流和插槽解析到生效写入者以及提供该值的 `token`（若有）。

## 九、样式与修饰符

### 样式定义与属性

`style name { property: value ... }` 声明模块私有样式，`pub style` 使样式可被其他文件导入。属性值可以是单个字面量或带括号的元组，例如 `border: (1, #334155)`。

元素后的前置修饰符 `.property(literal, ...)` 应用单个属性。元素上的 `.use(name)` 与样式块中的 `use: name` 应用整组命名样式。

样式条目和修饰符参数只能是字面量、主题令牌引用（`theme.TOKEN`）或样式名，不能是组件表达式。唯一的例外是[条件 `.use(...)`](#条件样式) 的条件。若需要响应式尺寸，请使用元素命名参数（例如 `padding: pad`）。六个弹性尺寸属性（`grow`、`shrink`、`min_width`、`max_width`、`min_height`、`max_height`）仅作为样式属性和修饰符提供，不接受作为元素命名参数。

| 属性 | 值 | 适用元素 |
| --- | --- | --- |
| `padding`、`padding_x`、`padding_y`、`width`、`height`、`radius` | 数字（字面量或数值令牌） | 所有元素 |
| `grow`、`shrink` | `[0, 1,000,000]` 内的数值系数（字面量或数值令牌） | 所有元素 |
| `min_width`、`max_width`、`min_height`、`max_height` | `[0, 1,000,000]` 内的尺寸（字面量或数值令牌） | 所有元素 |
| `bg` | 颜色或[渐变](#视觉效果) | 所有元素 |
| `border` | `(width, color)`（字面量或匹配类别的令牌） | 所有元素 |
| `hover_bg` | 颜色或[渐变](#视觉效果) | `Button` |
| `opacity` | `[0, 1]` 内的数值（字面量或数值令牌）；默认 `1` | 所有元素 |
| `clip` | 样式块中为布尔值；修饰符 `.clip()` 不带参数并设为 `true`；默认 `false` | `Column`、`Row` |
| `shadow` | `(x, y, blur, color)`（字面量或匹配类别的令牌） | 所有元素 |
| `size` | 数字（字面量或数值令牌） | `Text`、`Button`、`TextInput` |
| `color` | 颜色（字面量或颜色令牌） | `Text`、`Button`、`TextInput` |
| `bold` | 布尔值；修饰符 `.bold()` 不带参数 | `Text`、`Button`、`TextInput` |
| `use` | 样式名 | 遵循其所包含属性的适用范围 |

### 取值范围、优先级与诊断

尺寸、内边距、圆角半径、边框宽度和 `min_*`/`max_*` 边界必须为有限数，且位于 `[0, 1,000,000]` 逻辑像素区间内；`grow` 与 `shrink` 必须为有限数，且位于 `[0, 1,000,000]` 内。字号必须为有限数，转换为 `f32` 后大于 `0`，且不超过 `10,000` 逻辑像素。`opacity` 位于 `[0, 1]`，渐变角度位于 `[-360, 360]` 度，阴影的 `x` 与 `y` 位于 `[-1,000, 1,000]`、`blur` 位于 `[0, 200]` 逻辑像素。超出范围会报 `style.value`，包括未被使用的样式定义。

元素以自身命名参数作为起点。样式条目、修饰符与多次 `use` 按源码顺序生效，同一属性以最后一次写入为准。`use` 会在书写位置叠加目标样式中已声明的属性。`padding` 同时写入水平和垂直内边距（`padding_x` 与 `padding_y`）。编译器会校验每一处参数与样式值（即使被后续写入覆盖）；`weft-engine` 构帧时仅求值最终生效的样式绑定，并在元素的活动主题下解析最终生效的令牌引用。

其余样式错误包括：`style.target`（元素不支持该属性）、`style.unknown_property`（未知属性或修饰符）、`style.signature`（参数个数或值类别错误）、`style.unknown_reference`（引用当前文件不可见的样式）、`style.cycle`（循环 `use` 继承）、`style.duplicate`（重复的样式定义或导入绑定）以及 `theme.token`（未知令牌名）。

完整样式、主题与弹性布局规则见 [RFC 0002](rfcs/0002-wf-style-and-modules.md)、[RFC 0008](rfcs/0008-theme-tokens.md) 与 [RFC 0009](rfcs/0009-flex-sizing-and-text-measurement.md)。

### 条件样式

内置元素上的 `.use(if cond { a } else { b })` 从多个命名样式中应用一个。可以有 `else if` 分支，最后的 `else` 可以省略：省略时，若所有条件都为 `false`，则不应用任何样式。每个块恰好包含一个样式名。

- **适用位置。** 只有内置元素的 `.use(...)` 修饰符接受这种形式，样式定义中的 `use:` 条目和其他修饰符都不接受。
- **叠加。** 选中的样式在该修饰符的位置叠加它所设置的属性，因此后续修饰符仍按属性优先。未选中的样式没有任何效果。
- **检查。** 条件必须是 `bool`（`type.mismatch`）。每个命名样式无论能否被选中，都会解析并按该元素检查（`style.unknown_reference`、`style.target`）。
- **求值。** 构帧时按源码顺序对条件求值，并跳过选中分支之后的条件。条件可以读取字段以及作用域内的循环与模式绑定。条件求值失败会使该帧失败。`padding: pad` 这类命名参数只有在选中样式之后仍然生效时才会求值。
- **身份。** 切换选中的样式会保留元素的焦点、按压、编辑状态和滚动偏移。

下面的示例切换按钮的标签与样式，并且只在 `chosen` 为 `true` 时应用第二个样式（`weft check` 通过）：

<!-- check: ok -->
```weft
style task { padding: 8 bg: theme.surface }
style finished { use: task color: #64748b }

component Task {
    state done: bool = false
    state chosen: bool = false

    view {
        Button(if done { "[x]" } else { "[ ]" }, on_click: { done = !done })
            .use(if done { finished } else { task })
            .use(if chosen { finished })
            .radius(6)
    }
}
```

### 视觉效果

渐变背景、`opacity`、`clip` 与 `shadow` 是与其他属性一样的样式属性：值为字面量与主题令牌，随主题或[条件 `.use(...)`](#条件样式) 变化，不随组件字段变化。`bg` 是一个槽位，因此后写的颜色替换渐变，反之亦然；渐变与阴影各自整体写入。下面的示例用到了全部四种效果（`weft check` 通过）：

<!-- check: ok -->
```weft
theme night {
    surface: #1e293b
    accent: #38bdf8
}

style card {
    padding: 16
    bg: linear(180, theme.surface, #0f172a)
    radius: 16
    clip: true
    shadow: (0, 8, 24, #00000066)
}

style dimmed { opacity: 0.5 }

component Panel {
    state busy: bool = false
    theme = night

    view {
        Column(gap: 8).use(card).use(if busy { dimmed }) {
            Button(if busy { "Saving" } else { "Save" }, on_click: { busy = !busy })
                .bg(linear(90, theme.accent, #6366f1))
                .hover_bg(radial(#7dd3fc, theme.accent))
                .shadow(0, 2, 6, theme.surface)
        }
    }
}
```

**渐变**（`bg` 与 `hover_bg`）

- `linear(angle, color, ...)` 即 CSS `linear-gradient(<angle>deg, ...)`：角度以度为单位，位于 `[-360, 360]`，0 指向上、90 指向右、180 指向下。渐变线穿过盒中心，长度恰使四角取得首色与末色。
- `radial(color, ...)` 即 CSS `radial-gradient(...)`：以盒中心为圆心、与盒同比例的椭圆，在四角达到末色。
- 渐变接受 2 到 8 个颜色（字面量或颜色令牌）；其他数量或未知名称产生 `style.signature`。颜色等距分布，在 sRGB 中按预乘 alpha 插值。
- 渐变填充带圆角的边框盒，位于边框之下。没有面积的盒不绘制渐变。文字颜色与边框颜色仍是纯色。
- 未设 `hover_bg` 的 `Button` 在悬停时保持其 `bg`，无论是否为渐变。

**不透明度**

- `opacity` 将元素及其内部的一切（阴影、背景、边框、文字、子元素与焦点环）画成一幅图，再将这幅图整体混合一次，因此重叠部分不会互相透出。嵌套的取值相乘。
- 它只改变绘制：布局、命中、悬停、焦点、按键与滚动保持不变，取 0 时也一样。要禁用控件，请省略其动作。取 1 时元素的绘制与未设该属性相同；取 0 时完全不绘制。
- 它不裁剪：伸出盒外的内容（如阴影）保持可见。
- 不透明度大于 0 且小于 1 的元素最多 3 层相互嵌套（含元素自身），无论是否可见。第 4 层使该帧失败，报 ``element `Column` in component `Card`: more than 3 nested elements have an opacity between 0 and 1``，指明该元素与其所属组件。首帧失败的程序无法启动；之后失败的帧在窗口中保留上一幅画面并报告错误。`weft snapshot` 与 `weft play` 同样报告。原因是渲染器的一个固定上限（[威胁模型](threat-model.zh-CN.md#六假设与已知缺口)）。

**裁剪**（`Column` 与 `Row`；`ScrollView` 总是裁剪，不接受该属性）

- `clip` 将子元素（含其阴影与焦点环）的绘制裁剪到元素带圆角的边框盒内。元素自身的边框绘制在子元素之下，自身的阴影不被裁剪。
- 命中与之一致：按钮、输入框或滚动视图的隐藏部分不接受点击、悬停或滚轮。隐藏的控件仍在焦点顺序中。
- 它不改变布局。用 CSS 的说法是 `overflow: clip` 而非 `overflow: hidden`：自动最小尺寸保持不变，如需让子元素收缩，请添加 `min_width: 0` 或 `min_height: 0`。
- 它不滚动。滚入视口只移动外层滚动视图。

**阴影**

- `shadow: (x, y, blur, color)` 即 CSS `box-shadow: x y blur color`：形状为带圆角的边框盒，按 `x`、`y` 偏移，再以标准差为 `blur` 一半的高斯模糊。渲染器对高斯做近似。
- 阴影绘制在元素背景之前，且只在边框盒之外，因此半透明背景不会透出阴影。alpha 为 0 的颜色不绘制任何内容，可用来取消较早样式设置的阴影。没有面积的元素不投射阴影。
- 阴影不占空间、不接受点击，也不扩展滚动范围。外层 `ScrollView`、外层 `clip` 与窗口会将其裁掉。

**绘制顺序。** 单个元素自下而上为：阴影、背景、边框、自身文字或子元素（如有裁剪则在裁剪内）、焦点环。`opacity` 包住以上全部。

### 主题声明与令牌引用

`theme name { token: value ... }` 声明模块私有主题；`pub theme` 使主题可被导入（第四节）。主题中省略的每个令牌均取自内置主题（第八节）。可达模块中的所有主题都会接受校验，无论是否有组件选用它。

- **主题条目值与范围。** 颜色令牌接受任意 3、6 或 8 位十六进制颜色字面量。数值令牌接受该令牌合法范围内的数字字面量：`gap`、`button_padding` 与 `button_radius` 使用尺寸范围 `[0, 1,000,000]`；`font_size` 使用字号范围 `(0, 10,000]`（转换为 `f32` 后须为正数）。
- **主题声明错误。** 未知令牌名报 `theme.token`；值类别错误（包括裸名称或 `theme.TOKEN` 引用）报 `style.signature`；越界或负数报 `style.value`；同一主题中重复设置同一令牌在第二个条目处报 `name.duplicate`。
- **令牌引用。** 凡是样式条目或修饰符参数接受某类字面量的位置，都可以使用同类别的 `theme.TOKEN`（颜色令牌用于 `bg`、`hover_bg`、`color`、边框颜色、阴影颜色与渐变颜色；数值令牌用于 `opacity`、渐变角度、阴影偏移与模糊、`padding`、`padding_x`、`padding_y`、`width`、`height`、`radius`、`size`、边框宽度、`grow`、`shrink`、`min_width`、`max_width`、`min_height` 与 `max_height`）。令牌引用像字面量一样参与样式拍平（`use` 叠加，后者覆盖前者），并在构帧时按每个元素的活动主题解析。元素命名参数是表达式，不能引用令牌（`Column(gap: theme.gap)` 读取的是名为 `theme` 的字段）。
- **全图范围校验。** `theme.TOKEN` 中出现未知令牌报 `theme.token`，类别不匹配报 `style.signature`。对每一处数值令牌引用，编译器都会拿该令牌在内置主题以及整个可达模块图中所有已声明主题里的原始 `f64` 值（转换为 `f32` 之前）对照目标属性的范围进行检查，且不受导入顺序影响。只要任意主题越界，该引用即报告一条 `style.value`，并指明首个违规主题（`built-in theme` 优先，随后按诊断中显示的相对根 `/` 路径与源码顺序排列已声明主题；显示路径相同的文件（仅当路径不是合法 Unicode 时才会出现）保持编译器处理其模块的顺序，该顺序可能取决于导入顺序）。因此，即便文件中没有任何主题声明，`.size(theme.button_radius)` 也会报 `style.value`，因为 `button_radius` 在 `built-in theme` 中为 `0`。

下面的示例声明了 `dark` 与 `light` 主题，在样式和修饰符中引用令牌，通过 `theme = skin` 选择响应式主题并在二者之间切换（`weft check` 通过）：

<!-- check: ok -->
```weft
pub theme dark {
    window_bg: #181818
    surface: #1e293b
    border: #334155
    text: #f8fafc
    accent: #0ea5e9
    on_accent: #f8fafc
    button_radius: 8
}

theme light {
    window_bg: #f1f5f9
    surface: #ffffff
    border: #cbd5e1
    text: #0f172a
    accent: #0369a1
    on_accent: #ffffff
    button_radius: 8
}

style panel {
    padding: 16
    bg: theme.surface
    border: (1, theme.border)
    radius: theme.button_radius
}

component Themed {
    state skin: theme = dark
    theme = skin
    view {
        Column(gap: 10).use(panel) {
            Text("Active theme").color(theme.text)
            if skin == dark {
                Button("Light", on_click: { skin = light }).bg(theme.accent).color(theme.on_accent)
            } else {
                Button("Dark", on_click: { skin = dark }).bg(theme.accent).color(theme.on_accent)
            }
        }
    }
}
```

下面的示例在主题声明和修饰符中使用了未知令牌（两次 `theme.token`），并将 `theme.button_radius` 传给 `.size(...)`（对照 `built-in theme` 报 `style.value`）：

<!-- check: style.value theme.token theme.token -->
```weft
theme bad {
    unknown_color: #112233
}

component BadThemeTokens {
    view {
        Column.bg(theme.missing) {
            Text("Hi").size(theme.button_radius)
        }
    }
}
```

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

按钮点击处理（`on_click`）、`TextInput` 事件处理（`on_change`、`on_submit`）、组件回调 `prop` 参数和生命周期钩子（`on_mount`、`on_unmount`）均执行动作块（`{ statement, ... }` 或 `|params| { statement, ... }`）。`on_click`、`on_change`、`on_submit` 和回调 `prop` 参数还接受转发的回调 `prop`（`on_click: on_confirm`、`on_change: on_edit`、`on_submit: on_send`、`on_pick: my_pick`）。语句之间的逗号可选，也允许空动作块 `{}`。

### 参数列表

动作块可以在 `{` 之前以参数列表开头：`|a, b|`、`|a,|`、`|a|`、`||` 或 `| |`。省略参数列表、写作 `||` 以及写作 `| |` 都表示零个参数。

- 参数个数必须与期望的回调签名一致（`on_click`、`on_submit`、`on_mount` 和 `on_unmount` 期望零个参数；`on_change` 期望一个 `string` 参数；组件回调 `prop` 期望其 `action(...)` 类型的参数列表）；个数不符时在参数列表处（未写参数列表时在动作块处）报 `type.mismatch`，并将这些参数以未知类型绑定到作用域中，从而避免其使用处产生级联诊断。
- 当个数一致时，每个参数获得期望的类型（`on_change` 为 `string`，组件回调 `prop` 为其 `action(...)` 类型中对应位置的类型），可以在表达式中读取、作为回调或方法参数传入，并在其类型为可显示类型时插入字符串模板。
- 参数是只读局部名称。向参数赋值报 `action.immutable`。
- 参数与组件字段、外层循环或模式名称、或先前参数重名时，在该参数处报 `name.duplicate`。
- 将动作块（无论是否带参数）用在 `on_click`、`on_change`、`on_submit`、组件回调 `prop` 参数或生命周期钩子之外的任何位置都会报 `action.context`。

### 赋值与调用语句

动作块中的每条语句要么是赋值（`target = expression`），要么是回调调用（`callee(arg, ...)`）：

- **赋值。** 每个赋值目标必须是 `state` 字段。向 `prop`（包括回调 `prop`）、`derived` 字段、`inject` 字段、块参数、循环变量或模式绑定赋值报 `action.immutable`，向未知名称赋值报 `name.undefined`。右侧表达式按该字段的类型检查，适用第五节的 `int` 到 `float` 隐式转换规则以及列表与选项规则，其他类型不匹配报 `type.mismatch`。
- **调用语句。** 被调用方必须是组件的回调 `prop`。参数只接受位置参数（命名参数报 `element.arity`），允许尾随逗号。参数个数不对在被调用方名称处报 `call.arity`。调用已定义但不是回调的名称（非回调字段含 `inject` 字段、参数、循环变量、模式绑定或记录名）报 `call.unknown`，调用未定义名称报 `name.undefined`。每个参数按对应形参类型作为期望类型检查，因此 `int` 会转换为 `float`，列表字面量与选项表达式也会从形参类型获取期望类型；其他类型不匹配报 `type.mismatch`。

### 转发

- 在 `Button` 上的 `on_click: name` 以及在 `TextInput` 上的 `on_submit: name`，当 `name` 是无参回调 `prop`（`action` 或 `action()`）时会直接转发该回调。转发带参数的回调 `prop` 报 `type.mismatch`。传入其他非动作块值仍报 `action.context`。
- 在 `TextInput` 上的 `on_change: name`，当 `name` 是类型为 `action(string)` 的回调 `prop` 时会直接转发该回调。转发其他签名的回调 `prop` 报 `type.mismatch`。传入其他非动作块值报 `action.context`。
- 在组件调用上，当调用方的回调 `prop` 的 `action` 类型与被调 `prop` 的类型完全相同时，`prop_name: name` 会直接转发该回调。传入具有不同 `action` 类型的回调或其他任何非动作块值均报 `type.mismatch`。

### 执行、顺序与失败

语句在单个响应式批处理（batch）中按源码顺序执行，每条赋值都会在下一条语句求值之前生效。

每次回调调用都在外层动作的同一个响应式批处理中按顺序执行以下三步：

1. 检查单次动作限制（每次外层点击/键盘激活、`on_change`/`on_submit` 动作与每个生命周期钩子均各自独立计算）：调用深度不得超过 64，单次外层动作或钩子中的总调用次数不得超过 65,536（空操作调用也计入）。超出任一限制均为求值错误，在参数求值前即停止动作或钩子。
2. 在调用方块的上下文中（包括其自身参数）按从左到右的顺序对所有参数求值。
3. 在调用方实例中解析被调用方，并在编写该动作块的作者组件实例中执行其绑定的回调块，将实参绑定到其形参上。块中的赋值写入作者实例的 `state` 字段，嵌套调用也在作者实例中解析；转发的回调保持其原始作者实例。写在循环体或模式分支内的回调块读取接收该回调的组件调用所创建实例的当前循环与模式绑定（转发时同样保持该关联）。通过实验性 `weft-host` crate 嵌入程序的 Rust 宿主可用 `App::on_event` 绑定根组件回调 `prop`（[RFC 0010](rfcs/0010-embedding-api-and-host-bridge.md)）；调用已绑定的根回调（包括转发给子组件或 `on_click`、`on_change`、`on_submit` 的情形）会以该根 `prop` 的名称入队一条宿主事件，并在外层动作或当次提交的钩子结束后于 UI 线程投递。省略的回调 `prop` 或未绑定的根组件回调仍不执行任何操作，但参数仍会求值，因此失败的参数（例如除以零）同样会中止整个外层动作。

若任意语句在任意深度求值失败，整个外层动作即告中止，各层级上此前已执行的赋值均保持生效；运行中的窗口会向标准错误输出 `action error: ...` 并继续响应交互。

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

下面的示例调用了回调 `prop`（演示 `int` 到 `float` 转换与期望列表元素类型）、使用了空参数列表 `||`，并向 `on_click` 转发了无参回调 `prop`（`weft check` 通过）：

<!-- check: ok -->
```weft
component CallbackActions {
    prop on_done: action
    prop on_pick: action(int, float, list<int>)
    state count: int = 0
    view {
        Column(gap: 8) {
            Button("Pick", on_click: || {
                count = count + 1
                on_pick(count, 7 / 2, [])
                on_done()
            })
            Button("Done", on_click: on_done)
        }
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

下面的示例在 `on_click` 上声明了参数并对其赋值，产生 `type.mismatch` 和 `action.immutable`：

<!-- check: action.immutable type.mismatch -->
```weft
component BadParams {
    view { Button("Go", on_click: |item| { item = 1 }) }
}
```

下面的示例传入了命名参数、参数个数错误、调用了非回调字段，并将带参数的回调转发给 `on_click`，产生 `element.arity`、`call.arity`、`call.unknown` 和 `type.mismatch`：

<!-- check: call.arity call.unknown element.arity type.mismatch -->
```weft
component BadCalls {
    prop on_pick: action(int)
    state count: int = 0
    view {
        Column {
            Button("Bad", on_click: {
                on_pick(id: 1)
                on_pick()
                count()
            })
            Button("Forward", on_click: on_pick)
        }
    }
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

JSON 输出（来自 `weft check --format json`、`weft snapshot` 与 `weft play`）遵循[机器可读调试输出](architecture.zh-CN.md#机器可读调试输出)中的模式。

### 错误恢复与各命令要求

错误恢复在可能的情况下保留相互独立的诊断：

- 每个保留下来的 `InvalidChar` 记号都会报告 `syntax.character`。但对跨行未闭合导入路径的恢复可能丢弃临时记号及其诊断（例如未闭合导入路径续行上的 `@` 只会报告 `syntax.import_path`）。
- 当表达式解析器消费了非法字符或非法数字字面量时，可以生成错误表达式节点；编译器会抑制该节点上的类型、常量与枚举诊断。连用的比较运算符同样会变成错误节点。带语法错误的类型标注也会变成错误节点：编译器不再为该标注报告其他诊断，这样标注的字段没有类型。
- 列表前瞻可能跳过非法字符：`Text(@)` 会丢失其标签并额外报 `element.arity`，而 `Text("x", @size: 16)` 保留了两个参数且仅报 `syntax.character`。
- 外层表达式或独立错误仍可能报告诊断：`align: @` 仅报 `syntax.character`，而 `align: 1 + @` 还会报告 `argument.enum`。
- 恢复可以在同一组件内继续推进，因此后续字段和元素仍会被校验。

各个命令对分析结果的要求不同：

- `weft check` 分析整个可达模块图并输出所有诊断。
- `weft ast` 仅读取指定文件，不解析导入也不执行语义校验。若文件无法读取则报入口 I/O 错误；否则向标准输出打印恢复后的语法树。若存在语法诊断，同时输出这些诊断并以退出码 1 结束；否则即使 `weft check` 会报语义错误，也以退出码 0 结束。
- `weft ir`、`weft run`、`weft dev`、`weft snapshot` 和 `weft play` 均要求整个可达模块图无错误。一旦存在任意诊断，`weft ir` 以空标准输出退出 1；`weft run` 与启动阶段的 `weft dev` 输出诊断并退出 1（启动后，`weft dev` 在保存无效文件时保持当前版本继续运行）；`weft snapshot` 与 `weft play` 以 JSON 输出诊断并退出 1。
- `weft-lsp` 分析宿主针对部分分析结果返回诊断和补全。用于检查项目中某个选定依赖的 `analyze_module` 不产出可执行程序。

### 诊断码列表

| 诊断码 | 含义 |
| --- | --- |
| `syntax.character` | 不能作为词法记号开头的字符，例如记号开头的非 ASCII 字母 |
| `syntax.color` | `#` 后连续的字母数字与 `_` 序列不是恰好 3、6 或 8 位十六进制数字 |
| `syntax.depth` | 嵌套（含元素、插槽节点与控制流节点；整条 `if`/`else if`/`else` 链计为一层）或表达式高度超过解析器上限（64） |
| `syntax.expected` | 解析器期望其他记号，包括在组件或视图内部开启了新声明、连用的比较运算符，以及 `slot { ... }` |
| `syntax.import_path` | 未在同行闭合的导入路径 |
| `syntax.number` | 超出有符号 64 位范围的整数，或无法转换为有限值的浮点数 |
| `syntax.string` | 未闭合的字符串 |
| `module.import` | 导入无法解析或读取：非法、不可移植或越界路径，文件缺失或非常规文件，非 UTF-8 文件，或超出单文件、单次分析、文件数或路径深度上限 |
| `module.limit` | 超出导入子句上限或共享依赖路径上的深度上限，或单缓冲分析输入超过 1 MiB |
| `module.cycle` | 循环导入，包括自导入（跨文件组件循环同样报此诊断） |
| `module.private` | 尝试导入非 `pub` 的样式、主题、记录、上下文或组件 |
| `module.missing_export` | 目标文件中没有以该导入名称声明的样式、主题、记录、上下文或组件 |
| `module.resolver` | 在未提供文件解析器的单缓冲分析中出现了已解析的导入声明 |
| `style.cycle` | 循环 `use` 继承 |
| `style.duplicate` | 同一文件中两个样式重名，无论是声明的还是导入的 |
| `style.signature` | 属性、修饰符或主题令牌条目的值数量或值类别不正确 |
| `style.target` | 目标元素不支持该样式属性，或在组件调用上应用了样式修饰符 |
| `style.unknown_property` | 未知的样式属性或修饰符 |
| `style.unknown_reference` | `use` 引用了当前文件不可见的样式 |
| `style.value` | 样式值、主题令牌值、数值令牌引用（在内置主题或任意可达主题中越界）或折叠后的数值参数超出范围，或在折叠数值参数时发生算术错误（例如零除数，即使分子读取了字段） |
| `theme.token` | 主题声明条目或 `theme.TOKEN` 引用中的未知主题令牌名 |
| `theme.context` | `theme` 类型（标注或推导得到，例如 `[dark]` 或 `some(dark)`）出现在 `prop`、`state`、`derived` 字段或 `context` 的完整类型之外的位置 |
| `name.duplicate` | 同一文件的组件、上下文、记录、样式和主题之间出现重名，导入的名称也计入（两个样式重名报 `style.duplicate`）；记录使用了内置类型（`int`、`float`、`string`、`bool`、`theme`、`list`、`option`、`action`）的名称；组件使用了内置元素（`Column`、`Row`、`Text`、`Button`、`TextInput`、`ScrollView`）或 `slot` 的名称；同一组件（含 `inject`）或同一记录中字段重名；同一主题中令牌重名；同一组件中出现第二个 `theme = expr` 成员；同一组件中对同一上下文出现两条 `provide`；同一组件中出现第二个 `on_mount` 或 `on_unmount` 生命周期钩子；循环或模式变量与同一 `for` 的另一个变量、字段（含 `inject`）或外层循环/模式变量重名；或动作块参数与字段（含 `inject`）、外层循环/模式变量或先前参数重名 |
| `name.undefined` | 表达式（包括在 `for` 的 `key` 子句中读取当前循环自身的 `index`、记录或上下文默认值中的名称，或在 `prop`/`state` 初始化表达式中读取 `inject` 字段；以上情形若有同名的可见主题，则引用该主题）、模板占位符（包括未匹配到局部字段、参数、循环或模式名称的主题声明名）、`TextInput` 的 `bind:` 目标、赋值目标、调用语句中的未定义名称，或 `provide`/`inject` 指向可见上下文以外的名称 |
| `type.unknown` | 类型标注没有指明任何类型：未知的名称、不是恰好带一个类型参数的 `list` 或 `option`，或其他类型上的类型参数 |
| `type.depth` | 类型中列表、选项与记录的嵌套超过 32 层，出现在标注、记录声明或推导出的表达式类型中 |
| `type.recursive` | 记录经由字段类型（含列表与选项）包含自身，或其字段默认值再次构造它（环中每个记录各报一条） |
| `type.inference` | 空的列表字面量 `[]` 或 `none` 出现在没有期望类型的位置（包括 `if some(x) = none`） |
| `type.mismatch` | 操作数、初始化表达式、上下文默认值、`provide` 表达式、`theme = expr` 成员表达式、参数、列表元素、赋值、`if` 条件（必须为 `bool`）、条件表达式或条件样式的条件（须为 `bool`）、条件表达式的值、`if some(x) = expr` 操作数（必须为选项）、`for` 列表（必须为 `list`）或 `for` 键（必须为 `int` 或 `string`）的类型不匹配，包括把列表、记录、选项、主题或回调用作标签或占位符，非 `string` 的 `TextInput` 值、`placeholder` 或 `bind` 目标 `state` 字段，动作块参数个数与期望回调类型不符（包括 `on_change`、`on_submit` 与生命周期钩子），转发的回调 `prop` 签名不匹配，或向回调 `prop` 传入非回调值 |
| `field.initializer` | 既无类型又无初始化表达式的 `prop`/`state`，类型没有默认值（如 `theme` 或含必填字段的记录）且缺少默认值/初始化表达式的 `state` 或 `context`，或缺少初始化表达式的 `derived` |
| `prop.missing` | 组件调用省略了既无初始化表达式又无类型默认值的 `prop`（每个缺失 `prop` 报一次） |
| `record.field` | 记录构造或 `with` 中缺少必填字段或出现未知字段，或 `.name` 不是该值的字段 |
| `call.unknown` | 该值的类型没有这个方法，或调用语句指向已定义但并非回调的名称（非回调字段含 `inject` 字段、参数、循环或模式变量、或记录） |
| `call.arity` | 调用 `some(...)`、列表或选项方法或回调时参数个数不正确 |
| `reactive.cycle` | 相互依赖的派生字段（环中每个字段各报一条） |
| `component.cycle` | 经由词法调用边（含分支、循环体与插槽内容）传递调用自身的组件（环中每个组件各报一条） |
| `number.division_by_zero` | 数值表达式中除以字面量 `0` 或 `0.0`（可带前置负号） |
| `view.missing` | 组件缺少 `view` 块 |
| `view.empty` | 存在且格式正确的合并 `view` 中没有根元素 |
| `element.unknown` | 既不是内置元素（`Column`、`Row`、`Text`、`Button`、`TextInput`、`ScrollView`）也不是可见组件的节点名称 |
| `element.arity` | 元素的位置参数数量不正确（包括既无值又无 `bind` 或多于一个位置参数的 `TextInput`），组件调用、记录构造或 `with` 中出现位置参数，或 `some(...)`、列表/选项方法调用、回调调用语句中出现命名参数 |
| `element.children` | `Text`、`Button` 或 `TextInput` 包含子元素，或向没有默认 `slot` 出口的组件调用提供了默认内容 |
| `slot.unknown` | `slot(name) { ... }` 提供者的名称在被调组件中没有对应出口 |
| `slot.duplicate` | 同一组件中同一插槽名（含默认插槽）出现两个出口，或同一次调用中同一插槽名出现两个提供者 |
| `slot.context` | `slot(name) { ... }` 提供者出现在组件调用子块的直接子节点以外的位置（包括子块内的 `if` 或 `for` 中），或 `slot` / `slot(name)` 出口出现在 `for` 循环体内 |
| `argument.duplicate` | 命名参数重复传入，出现在元素、组件调用、记录构造或 `with` 中 |
| `argument.unsupported` | 已知元素不支持该命名参数，或名称不是被调组件的 `prop`（包括 `state` 和 `derived` 字段） |
| `argument.unknown` | 在未知元素上传入了任何元素都不使用的参数名 |
| `argument.enum` | `align` 或 `weight` 的值不在允许的名称集合中 |
| `bind.target` | `TextInput` 的 `bind:` 参数不是裸 `state` 字段名（包括 `prop`、`derived` 或 `inject` 字段、循环变量、模式绑定、回调参数、可见主题或非名称表达式） |
| `bind.conflict` | `TextInput` 的 `bind:` 参数与位置值参数或 `on_change` 同时使用 |
| `action.context` | 动作块（无论是否带参数）出现在 `on_click`、`on_change`、`on_submit`、回调 `prop` 参数和生命周期钩子（`on_mount`、`on_unmount`）之外，`on_click`、`on_change` 或 `on_submit` 的值既不是动作块也不是转发的回调 `prop`，`action` 类型不是 `prop` 的完整类型（包括用在 `context` 上或位于 `option<T>` 内部），回调 `prop` 带有初始化表达式，或把回调当作值使用、在表达式位置调用 |
| `action.immutable` | 尝试向 `prop`（包括回调 `prop`）、`derived` 字段、`inject` 字段、动作块参数、循环变量或模式绑定赋值 |
| `internal.lowering` | 不应发生的编译器内部错误，请向维护者报告 |
| `io.entry` | 仅 JSON 输出：入口文件无法读取、超过 1 MiB 或不是 UTF-8 |
| `snapshot.component` | 入口文件中没有组件（`snapshot`） |
| `snapshot.node` | 格式合法的 `--node` 路径未命中任何节点（`snapshot`）；路径格式非法属于用法错误 |
| `snapshot.frame` | 构建快照帧时求值、布局或帧预算失败 |
| `play.component` | 入口文件没有组件（`play`） |
| `play.io` | 脚本无法读取或不是 UTF-8 |
| `play.syntax` | 脚本中某行不是一个步骤（脚本是不带 BOM 的 UTF-8） |
| `play.node` | 指针或 `wheel` 目标不存在、没有可见部分，或其中心被外层 `ScrollView` 或 `clip` 的圆角裁掉 |
| `play.expect` | `expect` 步骤不成立，包括在未报告运行时错误的步骤之后使用 `expect error` |
| `play.runtime` | 下一步没有用匹配的 `expect error` 应答的运行时错误，或程序启动失败 |
| `play.limit` | 脚本超过 1 MiB、重复后超过 10,000 个步骤，或单个步骤或启动阶段超过 100 帧 |

### `run` 与 `dev` 的运行时消息

- **`weft run` 的致命错误**输出一行 `runtime error: ...` 并退出 1。包括窗口、GPU 或文本引擎启动失败，打开窗口前的字段初始化、记录字段默认值或上下文默认值求值失败（如 `runtime error: integer division by zero` 或 ``runtime error: default of context `theme` failed: integer division by zero``），根组件的 `prop` 既无初始化表达式又无默认值（``runtime error: root component `App` requires prop `todo` ``），首帧求值失败（`initial frame evaluation failed: ...`），以及任意时刻的呈现错误（`render error: ...`）。
- **后续帧失败。** 在成功提交过一帧之后，任何构帧失败（包括重复键或非法文本查询结果）都会向标准错误输出 `frame evaluation error: ...`，同时保持最后提交的帧及其已提交的命中区域继续响应交互。在 DPI 变化尚未由新渲染帧提交前，点击与鼠标滚轮事件会暂时挂起（键盘输入不挂起）。
- **动作、钩子与宿主写入错误。** 点击、键盘激活、`on_change`、`on_submit` 动作或生命周期钩子求值失败均输出 `action error: ...`，并保留此前已生效的赋值；钩子失败时，该次提交的其余钩子仍会继续运行。在未安装 `on_error` 处理器的 `weft-host` 中，应用阶段失败的宿主写入或补丁输出 `host write failed: <prop>: <reason>`。
- **`weft dev`。** 启动阶段的源码错误会输出文件诊断并退出 1；启动或首帧致命错误输出 `error: ...` 并退出 1。启动后，保存有源码错误的文件会输出文本诊断；入口 I/O 失败输出 ``error: failed to read `PATH`: ...``；依赖 I/O 失败以 `module.import` 文件诊断输出；状态迁移或候选首帧失败输出 `reload failed: ...`。被拒绝的热重载不会替换当前生效版本。
- **转义。** `runtime error:` 行和 `weft dev` 的 `error:` 行仅转义 CR 和 LF。引擎输出的 `frame evaluation error:`、`action error:` 与 `reload failed:` 行原样输出、不做转义（`host write failed:` 仅转义 `prop` 名中的 CR 和 LF，其余部分不做转义）。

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
| 样式值 | 尺寸、内边距、圆角、边框宽度、弹性系数（`grow`、`shrink`）与边界（`min_*`、`max_*`） | 有限数，`0..=1,000,000`（尺寸/边界为逻辑像素；`grow`/`shrink` 为系数） |
| 样式值 | 字号 | 有限数，转为 `f32` 后 `> 0`，`<= 10,000` 逻辑像素 |
| 样式值 | 渐变颜色数 | 2 到 8 |
| 样式值 | 渐变角度 | 有限数，`-360..=360` 度 |
| 样式值 | `opacity` | `0..=1` |
| 样式值 | 阴影 `x`、`y` / `blur` | `-1,000..=1,000` / `0..=200` 逻辑像素 |
| 类型 | 列表、选项与记录相互嵌套的层数 | 32 层 |
| 值 | 单个列表的元素个数 | 65,536 |
| 值 | 单个值在所有嵌套层级上的列表元素、记录字段与 `some` 值总数 | 65,536 |
| 值 | 单个程序世代的各实例与存储的记录和上下文默认值合计保留的列表元素、记录字段与 `some` 值总数 | 1,048,576 |
| 字符串 | 单个求值后的字面量或构造模板 | 1 MiB UTF-8 字节 |
| 字符串 | 单个组件实例保留的字符串总量，包括列表、记录和 `some` 值中的字符串 | 4 MiB |
| 字符串 | 单个程序世代所有实例与存储的记录和上下文默认值合计保留的字符串总量 | 16 MiB |
| 实例 | 单个程序世代存活的组件实例数（含根实例、已分离实例与暂存实例） | 10,000 |
| 实例 | 组件实例嵌套深度（根实例深度为 1） | 256 |
| 动作 | 回调调用深度 | 64 |
| 动作 | 单次外层动作或钩子中的回调调用次数 | 65,536 |
| 输入 | `TextInput` 编辑提议 | 1 MiB UTF-8 字节（复制前排除 `Cc` 控制字符计算；超限编辑直接忽略） |
| 输入 | IME 预编辑文本 | 64 KiB UTF-8 字节（超限预编辑视作空文本，但保持组合开启） |
| 输入 | 指针按压定位光标时查询的编辑文本 | 512 KiB UTF-8 字节（超限时跳过宿主查询并保留刷新后的光标位置） |
| 帧 | 单次构帧的循环迭代次数（包括不渲染任何内容的迭代） | 100,000 |
| 帧 | 单帧渲染的内置元素数（同时约束焦点、编辑状态与滚动偏移数量） | 20,000 |
| 帧 | 单帧渲染的内置元素嵌套深度（根元素深度为 1） | 256 |
| 帧 | 相互嵌套的、不透明度大于 0 且小于 1 的元素数（含自身） | 3 |
| 帧 | 单帧标签与 `TextInput` 显示文本总量 | 512 KiB（`Text` 与 `Button` 标签在求值之后、测量之前计费；`TextInput` 在构帧时按规范化后的值计费，值为空时按占位文字计费，聚焦输入框显示预编辑时改按组合后的行计费） |
| 帧 | 测得的标签尺寸与 `TextInput` 文本查询几何 | 有限数，每轴/每项指标 `0..=1,000,000` 逻辑像素；预编辑区间须满足 `end >= start`（非法结果令当次构帧失败） |
| 帧 | 每次构帧单个标签出现位置测量的不同正换行宽度 | 16（加上自然宽度和零宽度 2 次预测量，合计最多 18 次宿主调用） |

保留的字符串、列表、记录和 `some` 分配——包括 `for` 键、组件循环/模式绑定、命中表与焦点顺序（为 `TextInput` 的值、`on_change` 和 `on_submit`）持有的循环/模式绑定，以及焦点、编辑状态、焦点顺序和每个 `ScrollView` 出现（即使不含可聚焦后代）持有的带循环键出现标识——在某个实例首次保留、或世代将其存储为记录或上下文默认值时计费一次，后续在各映射表与暂存/已提交帧之间共享且不重复计费，并在不再被任何保留值引用时释放。字符串字节同时计入该实例预算和世代总量；列表元素、记录字段与 `some` 单元只计入世代总量。`none` 与 `theme` 值不是分配，不计入任何预算。构帧期间，新暂存的保留值与上一已提交帧同时计费（共享分配只计费一次）；被放弃的构帧会释放仅由其暂存状态持有的费用，提交时则释放仅由被替换帧持有的费用。memo 不参与暂存：依据暂存绑定完成计算的存活 memo 会保留其值与费用，直到重新计算或所属实例被销毁。记录与上下文默认值在每个世代存储一次，只计入世代总量。丢弃世代会释放它对这些默认值的引用，每笔费用在该分配的最后一个保留引用被丢弃时释放。完整预算（含 `weft-host` 写入队列与宿主事件上限）、实施位置与威胁模型假设见[资源预算](threat-model.zh-CN.md#五资源预算)。

## 十三、尚未实现

- **规划于 M5 或更晚阶段**：
  - **富文本编辑与 IME**：文本选区（含双击/三击选词选行）、剪贴板、撤销/重做、按词或字素簇移动光标、完整双向文本编辑、多行文本输入、闪烁光标、焦点样式以及原生 IME 候选框覆盖预编辑区间定位。
  - **滚动**：平滑滚动、按手势链式滚动、滚动条以及水平或键盘滚动。
  - **焦点、输入与组合**：带作用域或自定义顺序的焦点树、全局/局部快捷键、无障碍（`accesskit`）以及组件 `prop` 的双向绑定。
- **RFC 0014 之外的视觉效果**：渐变颜色位置、多重阴影、阴影扩展、内阴影以及背景模糊。
- **尚未排期**：块注释、指数形式与前导小数点浮点字面量、字符串 `+` 运算符，以及字面量 `{name}` 的转义语法。
- **已知缺口**（当前行为，并非设计特性）：
  - 同一组件内的多个 `view` 块会被接受，其根元素会被拼接在一起；
  - `\{` 不会阻止模板插值；
  - 计算得到的零除数仅在求值时报错，而尺寸参数中折叠得到的零除数在检查阶段即报 `style.value`。
