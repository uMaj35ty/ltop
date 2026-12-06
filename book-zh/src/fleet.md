# Fleet(多机聚合)

`ltop fleet` 在一个终端里回答"我所有机器现在怎么样"。管理机通过 SSH
逐节点拉取 `ltop --json` 快照(schema v1),聚合成一张总览表。节点只需要
装了 ltop(任意 ≥ 0.2.3 版本)和 SSH 密钥访问——不要守护进程、不要
agent、不开端口、不装新软件。

## 配置一个节点

```console
$ ltop fleet setup air
```

doctor 会找到本机公钥,把一次性授权原样交给 `ssh-copy-id`(密码提示属于
ssh 而非 ltop——ltop 全程不经手凭据),验证节点上 `ltop --json` 可用并
报告版本与延迟,最后打印推荐的 *force-command* `authorized_keys` 行——
把密钥锁死为只执行快照命令(见[安全 → Fleet](security.md#fleetssh-多机聚合030-beta))。

## 添加节点

命令行给一次并用 `--save` 落盘:

```console
$ ltop fleet --host air --cmd '/opt/homebrew/bin/ltop --json' --host fedora --save
已保存 2 个节点到 /home/you/.config/ltop/fleet.conf
```

或直接编辑 `~/.config/ltop/fleet.conf`(手写的行在重写时原样保留):

```text
interval = 5          # 轮询间隔(秒)
timeout  = 15         # 单节点拉取时限(秒)
master   = on         # ControlMaster 连接复用
node = air
node = fedora
cmd fedora = /usr/local/bin/ltop --json
```

`cmd <节点>` 与 node 行顺序无关,macOS 上必须注意:非交互 ssh 会话没有
PATH,要给全路径(Homebrew 安装即 `/opt/homebrew/bin/ltop --json`)。

## 跑起来

在终端里 `ltop fleet` 打开它自己的 TUI(与六盒本地监控互相独立),
视觉语汇与主界面一致:圆角盒框、`┐…┌` 标题件、盲文走线、两行选中浮层、
同款 `[键] 标签` 页脚。三个盒子:

- **¹fleet**——整个 fleet 的 Σ rx / Σ tx 盲文走线,阻尼峰值归一(瞬涨
  缓落,一次突发不会压扁整条历史),外加一条节点状态条:每台一个
  `▲`(在线)/ `▼`(失败)/ `…`(首轮未回)
- **²nodes**——节点表。选中行自己的数字仍留在各自的表头下面,另加一行
  放表格装不下的事实(主机名、系统、ltop 版本、接口、LAN/磁盘计数)
- **³alerts**——活跃告警,一行一条(规则 — 节点);有告警时盒子转告警红

两种布局,**Tab** 切换:*classic*(走线在左、表在右)与 *wide*(走线
横贯在上)。盒子像单机的六盒一样拼成格子:³alerts 是贴底的通栏,上方留给
¹fleet 与 ²nodes——分割线从窗口一边一直通到另一边,不在屏幕中段断掉。
盒子键位沿用主 TUI 的习惯:**1/2/3** 显隐盒子,**←/→** 在盒子间移动
焦点,**z** 放大持焦的盒子。

- **↑/↓** 选择节点(排序变化时选中跟着节点走);焦点在 ³alerts 时滚动
  告警列表
- **enter** 节点详情——逐接口速率(流量大的在前,空闲接口折成计数)、
  LAN/磁盘数据、按网络流量排的前 5 进程,从该节点最近一次成功快照
  实时重建
- **s** 排序循环:声明序 → rx → tx → procs → conns(降序,失败节点沉底)
- **space** 暂停/恢复后台轮询,**r** 立即拉一轮
- **- / +** 轮询间隔:调短 / 调长(1 秒 … 60 秒,按档走)
- **c** 把选中节点最活跃进程的 `ssh <节点> 'kill <pid>'` 复制进剪贴板
  (OSC 52)——ltop 只负责*复制*,执行在你的终端里
- **h** / **?** 帮助,**esc** 关弹窗 / 退出放大,**q** 退出

节点从首帧起就在表上(第一轮落地前显示 `…`)。失败行数字置空、在原位
解释原因——分类短语加下一步该做什么("未配置 SSH 密钥 — 运行
`ltop fleet setup nas`");选中它还会给出原始报错和这台节点上次成功
是多久之前。详情弹窗(**enter**)仍从该节点最近一次成功快照重建,一台
节点挂了不会糊掉整个视图。

TUI 启动时用主界面保存的主题;`--theme <文件>` 可为本次运行换一个。

非交互运行(`--once`,或 stdout 不是终端)改为逐轮打印一张表——无头部署
(cron/systemd user unit)消费的就是这份输出:

```console
$ ltop fleet --once
[t+1794… ] round 1
node          rx       tx   net procs conns  ms   top talker
air      4.5KiB  8.9KiB          4    53  2075  ZCode Helper (2.1KiB/s)
```

`net procs` 是本轮采样窗内有网络 I/O 的进程数(ltop 做逐进程记账的
台账口径),不是节点的进程总数。

一轮要等所有节点应答或超时才结束,所以一台慢节点会拖住整轮:走线
按它的节奏前进,而不是按 `interval`。ssh 的连接超时管不到域名解析——
一台已经退役、mDNS 名字解析不出来的机器,每轮可能要白等 10 秒左右。
`--timeout` 按需收紧,退役的节点及时删掉。

## 告警

阈值规则写在 `fleet.conf`,触发时在跑 fleet 的那台机器上发**系统通知**
(Linux `notify-send` / macOS `osascript`;没有桌面会话时状态仍会在
TUI/CLI 里显示):

```text
alert node rx > 50M        # 节点收包超 50 MB/s
alert node tx > 1G         # 节点发包超 1 GB/s
alert proc chrome net > 20M   # 名字含 "chrome" 的进程(不区分大小写,
                              # 求和)流量超 20 MB/s
alert conn ip 203.0.113.7  # 出现到该 IP 的连接
alert new-device           # LAN 出现没见过的新邻居(瞬时)
alert node-down            # 节点连续 3 轮失联
```

防轰炸内建:规则需**连续 2 轮成立**(迟滞)才触发;回落发*已解除*
通知;滚动窗口每小时至多 20 条。持续活跃的告警重提冷却**逐次翻倍**
(10 分钟 → 20 → 40 …,封顶 16×),常离线节点挤不占新告警的预算;
节点失联期间其快照类规则整段冻结(不对旧数据重提或解除)。
`alert new-device` 刻意瞬时(首见即入基线,老设备永不误报),通知会
报出新设备的标识。有活跃告警时 ¹fleet 标题显示 `⚠ N`,³alerts 盒子
逐条列出;非 tty 运行输出 `⚠ …`/`✓ 已解除…` 行。通知为何从不携带远端 stderr
原文,见[安全 → Fleet](security.md#fleetssh-多机聚合030-beta)。

## 选项

| 旗标 | 含义 |
|---|---|
| `--host <目标>` | 轮询节点,可重复;本次运行覆盖 `fleet.conf` |
| `--cmd <命令>` | 最近一个 `--host` 的远端命令(默认 `ltop --json`) |
| `--save` | 把生效节点表写入 `fleet.conf` |
| `--once` | 单轮、非交互、退出 |
| `--interval <S>` | 轮询间隔秒数(默认 5,最小 1) |
| `--timeout <S>` | 单节点拉取时限秒数(默认 15) |
| `--theme <文件>` | TUI 用的主题文件(默认:主界面保存的主题) |
| `setup <目标> [--cmd <命令>]` | 密钥 doctor:装钥、验证、打印硬化行;`--cmd` 覆盖验证用的远端命令(macOS 给全路径) |

安全边界——只收密钥、零凭据存储、force-command 建议、控制只到复制为
止——见[安全 → Fleet](security.md#fleetssh-多机聚合030-beta)。

## 兼容性

线上格式是 additive-only 契约的 schema v1 快照:0.3.0-beta 管理机可以
混跑 0.2.3 和 0.2.13 的节点,未来节点加字段旧管理机也会忽略。低于
0.2.3(没有 `--json`)的节点在表里原位报告并给升级提示,不会静默失败。
