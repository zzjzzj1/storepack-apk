# DEX 与 ARM64 结构化记录

[O2 示例](o2.md) · [O3 分组](o3.md) · [区段读写](../src/structured/mod.rs) · [原始 DEFLATE 重建](deflate-replay.md)

服务端可以读取整个条目来识别记录边界。客户端只使用当前记录的列数据及已经写入本条记录的字节。单个记录对应 APK 中的一段连续输出。跨记录的指令、方法或变长结构保留原始残片。

## 记录边界

| 位置 | 布局 |
| --- | --- |
| 模式 69 | 结构化区段列表 |
| 模式 70 | 指定长度的 DEFLATE 纠错数据，随后是结构化区段列表 |
| 模式 71 和 72 | 按内部记录的模式解释。内部的 69、70 共用以上规则 |

区段列表以布局号 `0x81` 开始。后续按原顺序存放区段。每段有一个字节的类型和一个 ULEB128 输出长度。类型 0 后直接跟原字节，其余类型再给出 ULEB128 载荷长度及载荷。分列载荷内每列以 ULEB128 字节数开头。固定宽度整数均为小端。解码器遇到未知布局号、非法长度、未配对的关联区段或多余数据时返回错误。

```mermaid
flowchart LR
    A["模式 69 或 70"] --> B["区段列表"]
    B --> C["原字节、固定表或独立记录"]
    B --> D["类数据区段"]
    B --> E["代码区段"]
    D --> F["本记录的成员目录"]
    E --> F
    C --> G["同一条目内的连续明文"]
    F --> G
    G --> H["STORED 直接输出<br/>DEFLATE 按纠错数据重建"]
```

## DEX 表与字符串

[DEX 格式规范](https://source.android.com/docs/core/runtime/dex-format)定义了字段的物理宽度、排序和引用关系。[固定表](../src/structured/dex/tables.rs)和[变长记录](../src/structured/dex.rs)按各自的字段类型编解码。除另有说明外，差分的初值为 0。

| 类型 | 字段 | 表示 |
| --- | --- | --- |
| 1、18 | `string_ids.string_data_off` | 类型 1 保存相邻差分。类型 18 对照同一记录内后续字符串的物理位置，按相同偏差的连续区间编码 |
| 2 | `type_ids.descriptor_idx` | 相邻差分 |
| 3 | `shorty_idx`、`return_type_idx`、`parameters_off` | 紧凑索引、相邻差分、按字计的可选偏移 |
| 4、5 | `class_idx`、`type_idx` 或 `proto_idx`、`name_idx` | 按所属类分组。组头为 `2 × (行数 − 1) + 是否跳号`。实际所属类相对下一预期编号的差非零时单独保存。类型或原型保持 16 位。每组首个名称用紧凑索引，其余名称存与前项的差 |
| 6 | `class_idx`、`access_flags`、`superclass_idx`、`interfaces_off` | 有符号差分、ULEB128、紧凑索引、按字计的可选偏移 |
| 6 | `source_file_idx`、`annotations_off`、`class_data_off`、`static_values_off` | 原值加 1 后按 32 位回绕、按字计的可选偏移、两列按字节计的可选偏移 |
| 7 | `string_data_item` | 与前一串共享的字节数和带零终止符的后缀分列。共享长度用 ULEB128 |
| 8 | `type_list` | 头为 `4 × 元素数 + 对齐字节数`。随后分别保存 16 位类型序列和原始对齐字节 |
| 9 | `annotation_set_item`、`annotation_set_ref_list` | 每组元素数量与按字节计的可选偏移分列 |
| 10 | `annotations_directory_item` | 字段、方法和参数共用紧凑计数。成员编号在各组内差分。各类引用和类注解引用分别按字计可选偏移 |
| 11、16 | `class_data_item` | 静态字段、实例字段、直接方法、虚方法共用紧凑计数，分别保存编号差与访问标志。类型 11 的两类代码偏移分别按字计可选偏移，类型 16 使用成员目录 |
| 12、17 | `code_item` | 紧凑方法头、指令、引用、异常和尾部分列。类型 17 与类型 16 配对，类型 12 可以独立还原 |

- **紧凑索引**先存 16 位。达到 65,535 时再存超出部分，可表示 `NO_INDEX`。
- **可选偏移**将 0 保留给空引用。非零值相对于前一个非零值做有符号差分，映射到 ZigZag 编号后跳过会还原成 0 的位置。按字计时先将 32 位值循环右移两位，解码后循环左移还原。这个变换对常见的四字节对齐地址等于除以 4，同时保留不对齐值的低两位。
- **紧凑计数**从低位到高位，每项在一个公共字节中占两位。值为 3 时再从溢出列读取 `原值 − 3`，长度采用 ULEB128。
- **字符串偏移区间**在记录包含完整的偏移表和完整的字符串数据区、记录从 DEX 起点开始且两者数量一致时可用。先保存偏差为零的连续行数，随后重复保存有符号偏差变化和连续行数。编码长度不超过行数时选择类型 18。解码器按字符串写入位置生成表，再按区间修正。无需保留跨记录的字符串池。

MUTF-8 为每个 UTF-16 代码单元写一个起始字节。解码器分别统计前缀和后缀中高两位不等于 `10` 的字节数，二者之和就是长度字段。编码的空字符占一个单元，一对代理项占两个。前缀切点可以落在多字节编码内部。服务端核对原始长度和 ULEB128 宽度，无法精确复现就保留原区段。共享前缀可对照 [OpenJDK Pack200 的字符串池](https://github.com/openjdk/jdk8u/blob/6600b275d35eca9bee9c8a2ddcbbc09046649e5b/jdk/src/share/classes/com/sun/java/util/jar/pack/PackageWriter.java#L659-L722)。

根据字符串写入位置填回偏移表，可对照 [dexlib2 的 DexWriter](https://github.com/JesusFreke/smali/blob/v2.5.2/dexlib2/src/main/java/org/jf/dexlib2/writer/DexWriter.java#L411-L426)。原偏移和实际位置之间的偏差由区间数据保留。

## DEX 代码与成员目录

方法头将 `registers_size − ins_size`、`ins_size`、`outs_size`、`tries_size` 从高到低各用 4 位存入一个小端 16 位字。字段为 15 时另存 `原值 − 15`。前两项共用溢出列，后两项各用一列。`insns_size` 单独保存。局部寄存器数与紧凑头部的思路可对照 [ART CompactDex](https://android.googlesource.com/platform/art/+/ccb0019c9c60617dcd420c6c92a931e1d82c4920/libdexfile/dex/compact_dex_file.h#110)。[baksmali](https://github.com/JesusFreke/smali/blob/v2.5.2/baksmali/src/main/java/org/jf/baksmali/Adaptors/MethodDefinition.java#L182-L208) 也按寄存器总数和入参字数之差计算局部寄存器数。`debug_info_off` 采用可选偏移。尝试区间、异常处理表、对齐和方法末尾的原字节随记录保留。

[成员目录](../src/structured/dex/directory.rs)需要当前记录从 DEX 文件开头开始，包含前置索引以及完整的代码区和类数据区。非空类数据需要与类定义按序对应。两个区段可交换位置，中间允许存在其他表。目录条件不满足时，两段可分别编码。

每条指令由操作码确定引用列。[字符串和类型](../src/structured/dex/references.rs)始终可以独立处理。`const-string` 使用一列，类型引用分为类常量、转型、类型检查、实例创建和数组五列。每列存至多 255 个常用编号，按出现次数降序、编号升序排列，入表至少需要五次引用。选择符 0 到 254 是表内位置，255 从该列的原值区取 16 位编号。`const-string/jumbo` 的 32 位参数随宽常量保存。

类型 12 没有成员目录。四组字段引用分别保存与本列前一个编号的有符号差，五组调用各用一张常用编号表，未入表的方法编号直接跟在选择符 255 后。类型 17 与类型 16 的还原过程如下。

1. 服务端按代码项在文件中出现的顺序分配序号。解码端先从指令数、异常条目数和尾部长度重建每个序号的起点。
2. 每组第一个成员编号相对于该类在 ID 表中的起始编号编码。后续成员沿用 DEX 编号差。代码偏移列用 0 表示空，1 后跟显式偏移，其他值为 `2 + ZigZag(序号差)`。重复引用同一代码项时，第一次建立所属类，后续使用显式偏移。
3. 按 [Dalvik 指令格式](https://source.android.com/docs/core/runtime/instruction-formats)确定引用种类。四种字段访问分别是实例读、实例写、静态读、静态写。五种调用分别是 virtual、super、direct、static、interface。每种 range 调用使用对应的列。
4. 每个代码项重新开始记录最近的类型、字段和方法编号。每次引用先解码再更新。寄存器编号保留在指令中。

| 每列中的标签 | 含义 |
| --- | --- |
| `0..191`（字段）或 `0..127`（方法） | 高三位选类型来源，低五位是类内排名。按所属类的首个编号加排名恢复，并校验成员所属类 |
| `192..254`（字段）或 `128..254`（方法） | 查本列常用编号表，表内下标为 `254 − 标签` |
| `255` | 接下来两字节是完整编号 |

类型来源按顺序为当前方法所属类、最近类型、最近字段的声明类型、最近调用方法的返回类型。字段列再增加最近字段和最近方法各自的所属类。服务端在未使用类内排名的编号中，选取本列出现至少 5 次的编号，按次数降序、编号升序写表。每表以 1 字节计数开头，最多 63 个字段编号或 127 个方法编号。解码器直接读取表，无须重建频次。

[Pack200 规范中的引用分列](https://docs.oracle.com/javase/10/docs/specs/pack-spec.html)、[OpenJDK 的类内引用](https://github.com/openjdk/jdk8u/blob/6600b275d35eca9bee9c8a2ddcbbc09046649e5b/jdk/src/share/classes/com/sun/java/util/jar/pack/PackageWriter.java#L1472-L1515)和 [Zucchini 的 DEX 引用分类](https://github.com/chromium/chromium/blob/76c578866ce116d3553f4251035c3d8ea1dd5caf/components/zucchini/disassembler_dex.cc#L956-L1040)提供了可对照的方法。上面的目录、标签和频次规则定义了 APKR 的具体表示。[操作数分列](../src/structured/dex/operands.rs)独立处理条件跳转、部分常量、算术立即数与载荷。

## ARM64 指令与异常记录

[ARM64 变换](../src/structured/arm.rs)只处理小端 AArch64 ELF 中选定区段。类型 32、34 保存基址、目标表、跳转位移、调用目标、页号和指令字。类型 34 还包含操作数列掩码及被选中的列。

- **直接分支**保留 `B` 和 `BL` 各自的高六位。按 `((PC >> 2) + imm26) mod 2^26` 计算目标。原立即数字段放从 1 开始的表内编号。0 表示从独立列取值，`B` 取 ZigZag 编码的相对位移，`BL` 取归一化目标。
- **目标表**逐目标累加相应字面值的 ULEB128 字节数减一。累计值超过 4 的目标可入表。若超过 65,535 项，优先保留累计值高的目标，平局时优先较小地址。按地址排序后存数量与相邻差值，段内用 Zstd 5 对比有表和无表两种形式。
- **页地址**拼合 `ADRP` 的 `immhi` 与 `immlo`，将当前 PC 的页号与立即数相加后保留低 21 位。解码时减去 PC 的页号，再保留低 21 位，得到原始立即数。`ADD`、`SUB` 和访存指令独立按[操作数掩码](../src/structured/arm/operands.rs)读写。
- **异常展开表**用类型 33 编码完整的普通长度记录。遇到终止符、扩展长度、记录截断或不够容纳前缀时，余下部分按原字节保留。

地址位域可查 [AArch64 ELF ABI](https://github.com/ARM-software/abi-aa/blob/main/aaelf64/aaelf64.rst)。地址归一化和用标签表示目标可分别对照 [XZ 的 ARM64 BCJ](https://github.com/tukaani-project/xz/blob/v5.8.3/src/liblzma/simple/arm64.c) 和 [Chromium Courgette](https://chromium.googlesource.com/chromium/src/courgette/+/4cfff30bfcbb7028f6a522b5190ba47405fd00d0/assembly_program.h)。

### .eh_frame 逐字段表示

位置 `p` 相对本区段第一个完整记录。按 [LLVM 对 CIE 引用的解析](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/DebugInfo/DWARF/DWARFDebugFrame.cpp#L1199-L1218)，引用从其字段所在位置向前计数。引用可以落到本分段之外，无需读取目标 CIE。

| 字段 | 本区段的表示 |
| --- | --- |
| 长度与类别 | 头部值为 `2 × 尾部字节数 + 类别`，CIE 为 0，FDE 为 1。原长度分别加回 4 或 12 |
| CIE 标识或 FDE 引用 | CIE 写回 0。FDE 保存 `ZigZag(p + 4 − id)`。解码时用 `p + 4` 减去解码后的差值，还原非零引用 |
| FDE 载荷前两个 32 位字 `a`、`b` | `start = p + 8 + a`，存 `ZigZag(start − last)` 和 `b`，随后令 `last = start + b`。初值为 0，运算按 32 位回绕 |
| 其余数据 | CIE 和 FDE 的尾部各自按原顺序保存 |

以上预测适合常见的 32 位 PC 相对表示。即使某个 CIE 规定了不同的指针编码，两个载荷字也只参与可逆整数运算。其余字节无需解析。

## 客户端空间与验证

每个工作记录最多使用 65,536 个 32 位所属类索引和同等数量的代码位置，共 512 KiB。ARM64 目标表最多占 256 KiB。区段依次还原，两类索引复用同一份临时空间预算。这里的上限只覆盖这些索引，分包、Zstd 窗口、线程及进程其他内存另计。

[DEX 测试](../src/structured/dex/tests.rs)覆盖字符串、表项、跨段、共享方法及异常数据。[ARM64 测试](../src/structured/arm/tests.rs)覆盖地址回绕、索引和展开记录。[内存测试](../tests/restore_alloc.rs)模拟分配失败和重试。
