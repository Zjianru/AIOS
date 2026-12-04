# 内置 models.dev 目录

`models.dev.json.gz` 是 models.dev 原始 `api.json` 的 gzip，取自 Magpie 仓库
`yetone/magpie` 提交 `9257d80` 的 `internal/catalog/bundled/api.json.gz`：

- 来源：https://raw.githubusercontent.com/yetone/magpie/9257d80/internal/catalog/bundled/api.json.gz
- 那边记录的拉取时间：2026-12-02 07:46 UTC（`internal/catalog/bundled.go` 的 `bundledAt`）
- 大小：692036 字节；sha256：`c15852eee5361ba0e9729aef952fa41df79c7230759a1a4eb2dce8126bcd5884`

更新时照 Magpie 的 `go:generate` 重新抓一份，并把 `BUNDLED_AT` 改成抓取时间：

```sh
curl -fsS https://models.dev/api.json | gzip -9n > crates/model/src/catalog/models.dev.json.gz
```

这份内置目录只在读不到缓存时兜底；首次运行会把它写进缓存（mtime 记
`BUNDLED_AT`），随后按过期规则从网络拉新的。
