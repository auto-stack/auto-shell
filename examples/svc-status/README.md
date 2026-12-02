# svc-status —— 按端口检查服务状态

## 运行

```bash
# 检查内置的一组服务端口
ash examples/svc-status/svc-status.ash

# 传参覆盖端口表（格式 Name=Port,...）
ash examples/svc-status/svc-status.ash "Web=8080,API=3000"
```

## ash 版本亮点

- 用 `curl` 探活 `127.0.0.1:PORT`，经管道捕回末行 HTTP 状态码（空码或 `000` 按未响应处理）
- HashMap 配置服务名 → 端口，也可经 `$1` 传 `Name=Port,...` 覆盖
- 在线/离线汇总，离线则非零退出（便于告警串联）

## bash 对照

```bash
# bash:for + curl,变量计数靠手动
for p in 8080 3000 5432; do curl -s localhost:$p; done
```

bash 的问题:无名字映射、无汇总计数、状态码解析要 `awk`。ash 用 HashMap + 函数封装。

## ash 脚本

见 [svc-status.ash](svc-status.ash)

## 依赖

- ash v0.5+(需要 curl)
