# DEFLATE 逐字节验证

检查 74 个公开正例能否还原出原始 DEFLATE 字节，包括 Huffman 码表、匹配表示和填充位。仅比较解压后的明文会漏掉这些差异。

[用例清单](cases.csv) · [来源版本与 ZIP 摘要](sources.json) · [验证脚本](verify.py) · [Rust 回放测试](../../src/packet_encode.rs)

## 样本

| 来源 | 正例 | 覆盖内容 |
| --- | ---: | --- |
| [Microsoft preflate-rs](https://github.com/microsoft/preflate-rs/tree/4c1c8332eac4dd2b19fbd083907cab080cb017de/samples) | 45 | flate2、libdeflate、zlib、zlib-ng 等编码器及不同压缩等级 |
| [Google Wuffs](https://github.com/google/wuffs/blob/2d3f9c7f626b6e53a5792fc65768d7938699890f/test/c/std/deflate.c) | 7 | 跨块引用、距离 32768、特殊码树和固定码表 |
| [Go TestStreams](https://github.com/golang/go/blob/go1.25.0/src/compress/flate/flate_test.go#L82-L261) | 13 | 码长重复、空距离表、长度 258 的特殊写法 |
| [zlib-rs](https://github.com/memorysafety/zlib-rs/tree/7daf3c0d95f2ea56a464d0b71097e7079bf43430/test-libz-rs-sys/src/test-data) | 8 | 两条原始码流、六种 gzip 输入的 DEFLATE 部分 |
| [zlib puff](https://github.com/madler/zlib/tree/279160859f4f93fd9f70eca68d5a1a5dd8ebd10e/contrib/puff) | 1 | `zeros.raw` |

74 个样本按压缩内容去重后有 73 条码流。仓库只提供清单和校验摘要，原始测试数据遵循各来源项目的许可条款。

## 验证范围

- **原始码流。** 每个样本分别验证 4 种字面量布局、3 种连续数与长度表示、3 种距离表示的全部组合，共 2,664 次逐字节比对。
- **O2/O3 预测重建。** 直接按约 64 KiB 切分每条原始码流，逆序还原独立记录。每段分别使用经典预测器和 O3 上下文预测器，验证展开内容及原始压缩字节。该测试绕过文件类型与收益筛选，确保每个样本都进入[预测重建路径](../../src/deflate/predict.rs)。
- **完整容器。** 将原压缩字节直接放入 ZIP，保留流外的尾随数据。第二个 ZIP 额外包含一个大于 8 MiB 的 STORED 条目。将两份输入分别打包为 `.apkr`，覆盖普通分包和含大 STORED 分包的场景。
- **接口与并发。** 以 1、2、4、8 个工作线程验证 `restore`、`restore_into`、`restore_stream` 和 Unix 上的 `restore_file`。macOS 和 Linux 上共 32 次整包比对。

CI 通过 `python3 tests/deflate/verify.py` 运行该套件，无需 APK 或 Android 设备。
