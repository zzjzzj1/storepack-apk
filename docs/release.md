# StorePack APK 0.11.0-preview.1

O4 预览支持完整文件还原、单路响应流和多组并发下载。还原需要可定位的本地文件。需要顺序输出到安装会话时，请选择 O1～O3。

| 分发方式 | 原签名包 | 较 Zstd 19 节省 | 免压缩模拟包 | 较 Zstd 19 节省 |
| --- | ---: | ---: | ---: | ---: |
| 原始 APK | 15.80 GiB | — | 33.27 GiB | — |
| 直接 Zstd 19 | 14.76 GiB | — | 12.95 GiB | — |
| O1 | 13.49 GiB | 8.55% | 12.80 GiB | 1.15% |
| O2 | 12.14 GiB | 17.74% | 11.35 GiB | 12.36% |
| O3 | 11.44 GiB | 22.48% | 10.91 GiB | 15.79% |
| O4 | 10.96 GiB | 25.71% | 10.36 GiB | 20.01% |

按两组各 100 款应用的总字节数计算。免压缩组仅用于模拟测试。[包体与校验](../benchmarks/android/sizes.md) · [算法原理](o4.md)

## 试用

使用预览分支的 [Android AAR](../android/demo/libs/storepack-android-0.11.0-preview.1.aar) 和 [Demo](../android/demo/)，服务端从同一分支构建。

AAR SHA-256 `78cf6a2bdcd0e07f1d3945cd84f69eab4180adacd115a8d6eb9a809531c38d67`

```sh
cargo build --release --locked --bin storepack-apk
./target/release/storepack-apk pack base.apk demo.apkr -O4
./target/release/storepack-apk restore demo.apkr checked.apk
cmp base.apk checked.apk
```

[Android 接入和断点恢复](../android/README.md#o4-分组下载与恢复) · [命令行参数](../README.md#快速开始)
