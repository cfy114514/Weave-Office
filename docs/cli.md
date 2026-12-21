# 命令行(CLI)

Weave Office 的可执行文件本身就是命令行工具:第一个参数是下面的动词时,不开窗口,直接在四个编辑器的引擎上创建、读取、修改文档。设计目标是让 AI 代理和脚本能可靠地操作文档;思路参考了 [OfficeCLI](https://github.com/iOfficeAI/OfficeCLI)(只借鉴设计,不含其代码)。

给 AI 读的完整说明随程序发布,运行 `weave-office help agent` 即可打印(源文件 [crates/cli/AGENT.md](../crates/cli/AGENT.md))。

## 命令

| 命令 | 作用 |
|---|---|
| `create <文件> [--template 名] [--force]` | 按扩展名新建空白文档 |
| `info <文件>` | 类型、页数/工作表/幻灯片、元数据 |
| `view <文件> [outline\|text\|json]` | 带路径的大纲(默认)、纯文本、完整结构 |
| `view <文件> cells [路径]` | 只列出表格中实际有值或公式的单元格，可限定工作表或区域 |
| `get <文件> <路径>` | 读一个节点 |
| `set <文件> <路径> key=value…` | 改节点属性:文字、样式、加粗、颜色、单元格值/格式、版式、旋转等 |
| `add <文件> <父路径> --type 类型 [key=value…] [--after/--before 路径 \| --index N]` | 新增段落/标题/表格/分页符、工作表、幻灯片/文本框、PDF 页/文字 |
| `remove <文件> <路径>` | 删除段落/表格、工作表/清空单元格、幻灯片/形状、PDF 页 |
| `commands <类型\|文件> [关键字\|命令id]` | 列出引擎命令和参数 |
| `run <文件> <命令id> [key=value…] [--params JSON]` | 执行一条引擎命令,有改动才保存 |
| `batch <文件> [--input f.json \| --commands JSON]` | 执行一串命令(默认读 stdin),全部成功才写盘 |
| `export <文件> <输出>` | 另存为 PDF、PNG、CSV、HTML、Markdown、TXT、DOCX 等 |
| `help [agent\|paths\|props\|命令]` | 帮助;`props` 列出 set/add 支持的属性 |

通用选项:`--json`(统一 JSON 信封)、`--out 文件`(写到另一个文件)、`--dry-run`(不写盘)、`--keep-going`、`--save`、`--password`、`--page N`。

类型名:`word`(.docx .odt .rtf .md .txt .html)、`sheet`(.xlsx .ods .csv)、`slides`(.pptx .odp)、`pdf`;也接受 `docx`、`excel`、`ppt` 等别名。

## 输出与错误

`--json` 时成功为 `{"ok":true,"data":…}`,失败为 `{"ok":false,"error":{"code","message","suggestion","candidates","details"}}`;退出码 0 成功、1 失败、2 用法错误。错误码:`usage`、`not_found`、`exists`、`unsupported_format`、`unknown_command`(`candidates` 给出最相近的命令 id)、`invalid_params`、`invalid_path`、`password_required`、`open_failed`、`batch_failed`(`details.results` 列出每一步的状态)、`io`、`engine`。

## 路径

1 起算,`/` 是整个文档。文字:`/body/p[N]`、`/body/table[N]`、`/body/block[N]`;表格:`/Sheet1`、`/Sheet1/B2`、`/Sheet1/A1:C10`、`/sheet[N]`;演示:`/slide[N]`、`/slide[N]/shape[M]`、`shape[@id=…]`、`shape[@name=…]`;PDF:`/page[N]`。`view <文件> outline` 会列出所有路径。

`set`/`add`/`remove` 是对引擎命令的组合(定位光标、选中、格式化),效果与在编辑器里同样操作一致;回复里带 `commands` 字段列出实际执行的引擎命令,`set`/`add` 还返回改动后的节点。batch 里也能混用:`{"set":路径,"props":{…}}`、`{"add":父路径,"type":…,"props":{…},"after":…}`、`{"remove":路径}`。

注意:引擎命令的参数沿用各引擎自己的约定,例如演示命令里的 `index`/`at` 从 0 开始,PDF 工具的 `page` 从 1 开始。

## 读取稀疏表格

```sh
weave-office view 报价.xlsx cells --json
weave-office view 报价.xlsx cells '/sheet[1]/B2:Z50000' --json
weave-office view 报价.xlsx cells '/华东' --json
```

返回的 `count` 是记录总数。`sheets` 按工作簿顺序排列，每张表包含 `name`、`path`、`range` 和按行列排序的 `cells`。每条记录有可用于 `get` 的 `path`、单元格地址 `cell`、实际值 `value`、显示文本 `text` 和公式 `formula`。动态数组的溢出值也会列出。只含样式、批注或图片的空格子不占记录，详细信息可用 `get` 读取。

`cells` 一次最多返回 100,000 条记录，超过时会提示按范围拆分。需要保留空格子时用 `view 报价.xlsx text`。它输出制表符分隔的矩形，每张表的上限是 1,000,000 个位置。

## 矩阵和参数检查

```sh
weave-office set 报价.xlsx /Sheet1/B2 'values:=[[1,2],[3,4]]' --dry-run --json
weave-office set 报价.xlsx /Sheet1/B2:C3 'values:=[[1,2],[3,4]]' --json
```

单个地址允许矩阵向右和向下展开。显式范围限制写入，`C3:B2` 和 `B2:C3` 都从 B2 开始。`B2:B2` 只允许一个值。数值、文字、布尔值和 `null` 可作为元素。越过选区或工作表边界、空行、对象、同时传入 `value` 和 `values` 都会被拒绝。将公式作为 `value` 传入，例如 `'value==SUM(B2:C3)'`。

### 原样保存编号和以等号开头的文本

默认的 `value` 和 `values` 会像在表格里输入一样识别数字、日期和公式。一个订单号用 `text=`，批量写入外部数据用 `values` 搭配 `literal=true`。

```sh
weave-office set 报价.xlsx /Sheet1/A2 text=000123 --json
weave-office set 报价.xlsx /Sheet1/A3 'values:=[["6222000000001234567","=1+1",3.5,true,null]]' literal=true --json
```

第二条命令保留前两列的字符串，`=1+1` 不会计算。后三列分别写入数值、布尔值并清空原有内容。长编号请在 JSON 里加双引号，数值本身受电子表格精度限制。`batch` 也支持 `"props":{"text":"000123"}` 和 `"props":{"values":[["001","=A1"]],"literal":true}`。一次只能选用 `text`、`value`、`values` 其中一项，`literal` 只与 `values` 搭配。

需要保留单元格类型时，请使用 XLSX。CSV 和 TSV 没有单元格类型，表格软件重新打开时可能再次识别数字、日期和公式。

不要重复选项、同名参数或 JSON 字段。缺少值、额外的批处理字段和不适用于当前操作的选项会报错。名称或口令以 `--` 起头时使用 `--选项=值` 的形式。连续的 `get` 共享段落和表格位置索引，每次编辑或引擎命令都会使索引失效。

## 写盘

每次调用都会重新打开文件，光标和选区只在本次调用中有效。有依赖关系的编辑步骤应放进同一个 `batch`。某一步失败时，即使指定了 `--keep-going`，也不会保存这一批修改。

- 用 `--dry-run` 在内存中试做编辑。`create`、`export` 和显式指定的 `--out` 在试运行时会检查目标路径和输出格式。实际写入时才会验证转换能否成功。
- 用 `--out 副本.docx` 保存编辑结果。`--out` 和 `export` 的目标都必须与输入文件分开，通过符号链接指向原文件也会被拒绝。
- `batch`、`run --dry-run` 和 `run --out` 会拒绝 `file.save` 等自行写盘的引擎命令。需要导出时，在编辑成功后单独调用 `export`。

创建、保存和导出会先在目标目录下的临时子目录中生成同名文件，写入成功后再移到目标位置。`create` 默认保留已有文件，只有显式传入 `--force` 才允许覆盖。

使用 `--out` 或 `export` 时，命令会在打开文档前记录副本路径和已有文件的版本。写入前再次核对目标。处理过程中出现同名文件、目标被其他程序修改、文件改为只读或符号链接改指时，命令会停止写入。

覆盖已有文件时，命令会尝试取得独占锁。若文件被锁定，命令会返回 `file_busy`。在 Windows 上，检查原件或已有输出时遇到的共享冲突和区域锁也会返回这个错误。发现内容或路径指向改变时会返回 `file_changed`。遇到这两种错误，请先等文件可用，再重新读取并核对最新内容，或用 `--out` 写到新位置。直接循环重试可能覆盖他人的改动。

在支持交换文件的 Linux 和 macOS 文件系统上，命令会在交换后核对被替换的文件。Windows 使用 `ReplaceFileW` 并核对备份。发现其他程序抢先写入时，会尝试还原外部文件。如果还原过程中再次发生冲突，错误提示会给出保留副本的 `.weave-…` 目录。请检查原路径和该目录，另存所需版本后再清理。

有些网络共享、旧文件系统可能不支持锁或交换操作。回退到普通重命名时，最后一次核对与替换之间仍有很短的间隔。请避免多个程序同时写同一文件。

命令行参数需要能表示成 Unicode。遇到不可解码的文件名或参数时会报告序号并以状态码 2 退出，避免把命令作用到另一个拼写相似的文件。

原地编辑 `.txt` 和 `.text` 会保留已识别的编码、BOM 和换行方式。混合换行时，行数不变就按原行号保留行尾。增删行时，先匹配文件开头和末尾未变的行，新增行沿用前一行的行尾，在文件开头插入时沿用原首行的行尾。多处修改、排序或连续重复行可能有不止一种匹配方式，请核对改动区域的行尾。

无法无损编码时会保留原文件。需要转换为 UTF-8 时可显式使用 `--out 新文件.txt`，文本导出使用 CRLF。Markdown 等带格式文件仍通过各自的格式引擎读写。

命令行用文字处理引擎编辑纯文本。引擎将 U+FFFC 视为嵌入对象的占位符，还会过滤制表符、回车和换行以外的控制字符。原文含有这类字符时，原地保存会返回 `encoding`，避免修改一行时丢失另一行的字符。将它们作为新文字插入纯文本时会返回 `invalid_params`。若要按字面保留这些字符，请在桌面版的纯文本编辑器中操作。改为 UTF-8 也无法消除引擎对字符的限制。

### 选择输出格式

输出格式由目标文件的扩展名决定。当前引擎不支持的格式会返回 `unsupported_format`，已有目标文件会保留。

- 电子表格支持保存为 XLSX。另存到其他目录时，会按最终文件所在的目录调整指向其他工作簿的相对链接。XLS 和 ODS 只支持导入，编辑后可加 `--out 新表.xlsx`。
- 演示文稿可保存为 PPTX。PPT、PPTM 和 ODP 只支持导入。导出单页图片可用 `weave-office export 演示.pptx 第2页.png --page 2`，也支持 JPEG。暂不支持导出 SVG。
- PDF 编辑后可用 `--out 副本.pdf` 保存。转成其他格式请用 `export`，支持 PNG、TXT、DOCX、PPTX、RTF、HTML 和 Markdown。导出 PNG 时可用 `--page` 指定页码，从 1 开始。

## 实现

代码在 [crates/cli](../crates/cli)(`weave-cli`),只依赖四个引擎(`wordcraft-engine`、`gridcraft-engine`、`deckcraft-engine`、`pdfcraft-automation`),不依赖界面。`src/main.rs` 在第一个参数是动词且不是现有文件时转交给它,所以不增加第二个可执行文件。开发时可以不构建整个 App:`cargo run -p weave-cli --example weave -- help`。测试:`cargo test -p weave-cli`。

后续:驱动正在运行的 App(让 AI 的修改直接出现在打开的窗口里),以及表格单元格内段落等更深路径的写操作。
