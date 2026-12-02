// examples/loccount/loccount.ash
// 按语言(扩展名)统计代码行数。
// 展示: for 循环 + HashMap 分组聚合 + 字符串 split
//
// 用法: ash loccount.ash [目录]
// 默认: 当前目录,递归统计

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

    print("统计 " + dir + " 的代码行数(按语言分组):")
    print("-------------------------------------------")

    // 各语言对应的扩展名映射
    var langs = HashMap.new()
    langs.insert_str("rs", "Rust")
    langs.insert_str("py", "Python")
    langs.insert_str("js", "JavaScript")
    langs.insert_str("ts", "TypeScript")
    langs.insert_str("go", "Go")
    langs.insert_str("java", "Java")
    langs.insert_str("c", "C")
    langs.insert_str("cpp", "C++")
    langs.insert_str("sh", "Shell")
    langs.insert_str("ash", "AutoLang")

    // 按扩展名聚合行数和文件数(两个 HashMap)
    var loc = HashMap.new()
    var fcount = HashMap.new()

    // 遍历所有源码文件
    var files = system("find " + dir + " -type f \\( -name \"*.rs\" -o -name \"*.py\" -o -name \"*.js\" -o -name \"*.ts\" -o -name \"*.go\" -o -name \"*.java\" -o -name \"*.c\" -o -name \"*.cpp\" -o -name \"*.sh\" -o -name \"*.ash\" \\) 2>/dev/null | grep -v node_modules | grep -v target || true")
    var lines = files.trim().lines()

    for fpath in lines {
        if fpath.trim().len() == 0 { continue }

        // 提取扩展名(最后一个 . 之后)
        var parts = fpath.split(".")
        if parts.len() < 2 { continue }
        var extension = parts[parts.len() - 1].lower()

        // 跳过不在映射里的扩展名
        if !langs.contains(extension.clone()) { continue }

        // wc -l 数行数
        var wc_out = system("wc -l < \"" + fpath + "\" 2>/dev/null || echo 0")
        var n = wc_out.trim()

        // 累加到该语言的 loc / 文件数
        if !loc.contains(extension.clone()) {
            loc.insert_str(extension.clone(), n.clone())
            fcount.insert_str(extension, "1")
        } else {
            var prev_loc = loc.get_str(extension.clone())
            var prev_fc = fcount.get_str(extension.clone())
            loc.insert_str(extension.clone(), (parse_int(prev_loc) + parse_int(n)).str())
            fcount.insert_str(extension, (parse_int(prev_fc) + 1).str())
        }
    }

    // 输出汇总表
    print("语言        | 文件数 | 代码行")
    print("------------|--------|-------")
    var grand_total = 0
    for (extension, lines_n) in loc {
        var lang = langs.get_str(extension)
        var fc = fcount.get_str(extension)
        print(lang + " | " + fc + "      | " + lines_n)
        grand_total = grand_total + parse_int(lines_n)
    }
    print("------------|--------|-------")
    print("总计        |        | " + grand_total.str() + " 行")
}

main()
