// examples/svc-status/svc-status.ash
// 服务状态检查:按端口检查一组服务是否在响应。
// 展示: HashMap 配置表 + for 循环 + curl 探活 + 状态汇总
//
// 用法: ash svc-status.ash [Name=Port,Name=Port,...]
// 不传参时内置检查一组常见服务端口(可传参覆盖,便于测试或定制)

fn check_port(name Str, port Str) bool {
    // 用 curl 探活:通过管道捕回末行 HTTP 状态码(000 或空串表示未响应)
    var out = system("curl -s -w \"\\n%{http_code}\" --max-time 2 http://127.0.0.1:" + port + " | cat")
    var code = "000"
    var rows = out.trim().lines()
    if rows.len() > 0 {
        var last = rows[rows.len() - 1].trim()
        if last.len() > 0 {
            code = last
        }
    }
    if code == "000" {
        print("  ✗ " + name + " (:" + port + ")  未响应")
        return false
    }
    print("  ✓ " + name + " (:" + port + ")  HTTP " + code)
    return true
}

fn main() {
    // 服务配置:名字 → 端口(可通过 $1 传 "Web=8080,API=3000,..." 覆盖)
    var services = HashMap.new()
    var target_spec = system("echo $1").trim()
    if target_spec.len() > 0 {
        var items = target_spec.split(",")
        var added = 0
        for item in items {
            var pair = item.trim().split("=")
            if pair.len() == 2 {
                var sname = pair[0].trim()
                var sport = pair[1].trim()
                if sname.len() > 0 && sport.len() > 0 {
                    services.insert_str(sname, sport)
                    added = added + 1
                }
            }
        }
        if added == 0 {
            print("无效的服务参数: " + target_spec + " (期望 Name=Port,...)")
            exit(1)
        }
    } else {
        services.insert_str("Web", "8080")
        services.insert_str("API", "3000")
        services.insert_str("DB", "5432")
        services.insert_str("Cache", "6379")
    }

    print("=== 服务状态检查 ===")
    print("")

    var up = 0
    var down = 0

    for (name, port) in services {
        if check_port(name, port) {
            up = up + 1
        } else {
            down = down + 1
        }
    }

    print("")
    print("=== 汇总: " + up.str() + " 在线, " + down.str() + " 离线 ===")
    if down > 0 {
        print("⚠ 有服务离线,请检查")
        exit(1)
    }
    print("✓ 全部在线")
}

main()
