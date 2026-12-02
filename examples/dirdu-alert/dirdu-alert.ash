// examples/dirdu-alert/dirdu-alert.ash
// 阈值告警：捕获 du 的记录数组，对超过阈值的目录逐条告警。
// 展示 PLAN-082 捕获形态：var rows = > 管道 得 Array<Obj>，
// rows.len() / rows[i].field / parse_int(r.bytes) 均可用——不再是 JSON 文本。
//
// 用法: ash dirdu-alert.ash [目录] [阈值MB，默认 100]

// PLAN-1182（裁定 7）：`.to_uint()` 已退役。这里显式处理 `?u64`：
// 解析失败按 0 处理（与原脚本把非数字当作 0 的行为一致）。
fn parse_int(s Str) {
    var n = 0
    is s.clone().parse_u64() {
        Some(v) -> { n = v.to(i32) }
        None -> { n = 0 }
    }
    return n
}

fn main() {
    var dir = system("echo $1").trim()
    if dir.len() == 0 { dir = "." }
    var threshold = parse_int(system("echo $2").trim())
    if threshold == 0 { threshold = 100 }
    var limit = threshold * 1048576

    // 形态 2：捕获记录数组（du 记录 {path size bytes}）
    var rows = > du $dir | where path != total | where path != .
    if rows.len() == 0 {
        print("no subdirectories under " + dir)
        exit(1)
    }

    var alerts = 0
    for r in rows {
        if parse_int(r.bytes) > limit {
            print("OVER: " + r.path + " = " + r.size)
            alerts = alerts + 1
        }
    }
    print("checked " + rows.len() + " entries, " + alerts + " over " + threshold + "MB")
    exit(0)
}

main()
