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
报告版本,最后打印推荐的 *force-command* `authorized_keys` 行——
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

- **¹fleet**——整个 fleet 的 Σ rx / Σ tx 盲文走线,刻度台阶归一(瞬涨
  即应、跌破半刻度才砍半:一次突发不会压扁整条历史,且事件之间旧图
  纹丝不动),**x 轴 = 真实时间**(每样本带拍时间戳,重采样到均匀时间
  网格——拉取延迟的抖动不会扭曲滚动速度),**按节点堆叠**:每台在线节点一段
  固定的身份色(层序 = 声明序,段厚 = 它在当拍 Σ 里的份额),谁在吃
  带宽直接从图上读。在线节点 6-8 台时声明序前 5 台入堆,其余并成一段
  暗色"其他";超过 8 台回落为纯 Σ 单线。状态条就是图例:每台一个
  `▲`(在线,用它的带色)/ `▼`(失败)/ `…`(首轮未回)
- **²nodes**——节点表。选中行自己的数字仍留在各自的表头下面,另加一行
  放表格装不下的事实(主机名、系统、ltop 版本、接口、LAN/磁盘计数)
- **³alerts**——活跃告警,一行一条(规则 — 节点);有告警时盒子转告警红

两种布局,**Tab** 切换:*classic*(走线在左、表在右)与 *wide*(走线
横贯在上)。盒子像单机的六盒一样拼成格子:³alerts 是贴底的通栏,上方留给
¹fleet 与 ²nodes——分割线从窗口一边一直通到另一边,不在屏幕中段断掉。
盒子键位沿用主 TUI 的习惯:**1/2/3** 显隐盒子,**←/→** 在盒子间移动
焦点,**z** 放大持焦的盒子。

- **↑/↓** 选择节点(排序变化时选中跟着节点走),或——³alerts 持焦时——
  选择告警行
- **enter**(³alerts 持焦)打开告警详情:规则、节点、触发时刻与已持续、
  当前测量(逐拍刷新)、重提次数与冷却档位、上次通知时间——再按
  **enter** 跳到该节点的详情
- **enter** 节点详情——逐接口速率(流量大的在前,空闲接口折成计数)、
  LAN/磁盘数据、按网络流量排的前 5 进程,从该节点最近一次成功快照
  实时重建
- **q** 退出,页脚置顶;**m** 紧随其后打开设置菜单——菜单里收着图形态
  (`n`:色带堆叠 → hybrid 色带+Σ 描线 → 纯 Σ 线;活跃节点超过 8 台时
  任何形态都渲染纯 Σ 线)、排序(`s`)、布局(`Tab`)和帮助入口;
  方向键约定俗成,不显示
- **space** 暂停/恢复后台轮询,**r** 立即拉一轮
- **- / +** 轮询间隔:调短 / 调长(1 秒 … 60 秒,按档走)
- **c** 把选中节点最活跃进程的 `ssh <节点> 'kill <pid>'` 复制进剪贴板
  (OSC 52)——ltop 只负责*复制*,执行在你的终端里
- **h** / **?** 帮助,**esc** 关弹窗 / 退出放大,**q** 退出(弹窗开着时
  `q` 先关弹窗,与主 TUI 同款习惯)

节点从首帧起就在表上(第一轮落地前显示 `…`)。失败行数字置空、在原位
解释原因——分类短语加下一步该做什么("未配置 SSH 密钥 — 运行
`ltop fleet setup nas`");选中它还会给出原始报错和这台节点上次成功
是多久之前。详情弹窗(**enter**)仍从该节点最近一次成功快照重建,一台
节点挂了不会糊掉整个视图。

TUI 启动时用主界面保存的主题;`--theme <文件>` 可为本次运行换一个。

鼠标与键盘同语义:点盒子换焦点,点 ²nodes / ³alerts 的行选中,
双击开详情,滚轮移动**指针所在盒子**的选中(该盒持焦时视口跟着走),
nodes 滚动条支持点轨道翻页与滑块拖拽;弹窗内滚轮滚动、点外面关闭。
(tmux 下需把 tmux 自己的 mouse 模式关掉,事件才到得了 ltop。)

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

轮询是按节点各自排期的:每台按自己的节奏拉,结果一到就落表,一台慢
节点或死节点不再拖住别人。走线、轮次计数与告警评估按 `interval` 的
固定节拍推进,与单次拉取快慢无关。失败的节点按递增退避重试(间隔
×2、×4 …,封顶 max(间隔, 30 秒)),不再每个节拍都来撞一次;恢复后在下一个节拍
内自动回到正常节奏。**space** 暂停整个轮询(在飞的拉取照常落地,节拍
冻结),**r** 让所有空闲节点立刻拉一次。固定节拍有一个推论:速率类
规则只认*新*样本——回答得比节拍还慢的节点,既不会拿旧突发触发告警,
也不会拿旧的平静去解除告警。`--once` 保持旧语义:全部节点并发拉一次
后退出。

ssh 的连接超时管不到域名解析——一台已经退役、mDNS 名字解析不出来的
机器,每次拉取可能要白等 10 秒左右。按节点排期之后,这个停顿只落在
它自己的节奏上(别的节点照常打拍),失败节点还会退避,不再每个间隔
都重试。`--timeout` 按需收紧,退役的节点及时删掉。

## 第二来源:`ltop serve`

SSH 拉取每拍都要在节点上跑一次 `ltop --json`,每份样本的成本 = 一轮
全新采样(约 1.2 秒)加一次 ssh 往返。`ltop serve` 是为"这很重要"的
场景准备的第二来源:节点上的一个只读 HTTP 端点,采样器常驻保温,
`GET /json` 直接吐最新快照——拉取毫秒级返回,节拍可以压到 1 秒。同一份
schema v1,同一条零特权红线。

节点上:

```console
$ ltop serve --port 7777
ltop serve: 已生成新 token——把它配进管理机(fleet.conf:token <节点> = 48b1…)
ltop serve: 监听 127.0.0.1:7777 —— GET /json(schema v1)
```

token 首启自动生成,存在 `~/.local/state/ltop/serve-token`(0600),只在
生成时打印一次。常驻用 systemd user unit(`deploy/ltop-serve.user.service`)
或 macOS 用户级 LaunchAgent——两侧都不需要 root;要"退出登录也跑"再配
`loginctl enable-linger` / 登录项。

管理机侧把该节点切到 http 并配 token:

```console
$ ltop fleet --host air --transport http --token 48b1… --save
```

或直接写 `fleet.conf`:`transport air = http`、`port air = 7777`、
`token air = …`。其余一切照旧:调度器、走线、告警、详情弹窗都不关心
节点用哪种传输,一个 fleet 可以 ssh/http 节点混跑。

管理机怎么够到绑在回环上的 serve:还是走它本来就在用的 ssh——拉取时开
`ssh -W 127.0.0.1:7777 <节点>`(stdio 直连节点 serve 口,加固 argv,
ControlMaster 复用)。`--bind` 可以把 serve 指到 Tailnet/局域网地址,
让其他客户端直接够到它(fleet 自己的拉取无论如何仍走 `ssh -W` 隧道);
此时 token 是唯一门禁,非回环绑定会有醒目警告。
一个尖角:`ssh -W` 隧道需要 *direct-tcpip* 通道,而 force-command
`authorized_keys` 行(`fleet setup` 的硬化)会拒绝它——隧道用日常密钥,
或者 ssh 传输保留 force-command、serve 只在可信网络上直接暴露。
token 的威胁模型见[安全 → Fleet](security.md)。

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
通知;滚动窗口每小时至多 20 条——Fire/重提/解除共享同一预算,抖动
规则从解除侧也超不了。被预算吞掉的解除通知**是欠账不是丢弃**:预算
一空出来,下一拍补发。解除后不足一个基础冷却又越线 = 同一次抖动:
沿用进行中的退避,Fire 与解除两侧都不响,悬在阈值上的规则两侧都花不掉
共享预算;解除满一个基础冷却后才算新的一段事。`node-down` 豁免迟滞(失联的
节点不会抖):连续 3 轮失败即触发,恢复 1 轮即解除。持续活跃的告警
重提冷却**逐次翻倍**(10 分钟 → 20 → 40 …,封顶 16×),常离线节点
挤不占新告警的预算;节点失联期间其快照类规则整段冻结(不对旧数据
重提或解除)。
`alert new-device` 刻意瞬时(首见即入基线,老设备永不误报),通知会
报出新设备的标识。上一台的通知还在冷却里时又冒出来的新设备**不会石沉
大海**:并进下一次 Fire/重提的话术,段先解除就在解除通知里点名
("期间还见到: …")。每节点基线封顶 4096 台(MAC 随机化风暴到此
打住);告警规则每 fleet 至多 **64** 条——超限行启动时警告一次、原行
留在文件里。有活跃告警时 ¹fleet 标题显示 `⚠ N`,³alerts 盒子
逐条列出;非 tty 运行输出 `⚠ …`/`✓ 已解除…` 行。通知为何从不携带远端 stderr
原文,见[安全 → Fleet](security.md#fleetssh-多机聚合030-beta)。

## 选项

| 旗标 | 含义 |
|---|---|
| `--host <目标>` | 轮询节点,可重复;本次运行覆盖 `fleet.conf` |
| `--cmd <命令>` | 最近一个 `--host` 的远端命令(默认 `ltop --json`) |
| `--transport <T>` | 最近一个 `--host` 用 `ssh`(默认)还是 `http`;`http` 经 `ssh -W` 隧道拉节点的 `ltop serve` |
| `--port <N>` | 最近一个 http 主机的 serve 端口(默认 7777) |
| `--token <HEX>` | 最近一个 http 主机的 serve Bearer token(http 必配;节点侧:`~/.local/state/ltop/serve-token`) |
| `--save` | 把生效节点表写入 `fleet.conf`;显式给的 `--transport`/`--port` 覆盖配置,没给的保持原值 |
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
