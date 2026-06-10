# ZLeanStore 写入策略量化原型

本项目是对论文 **[《How to Write to SSDs》](https://arxiv.org/abs/2603.09927)** 的一个简化量化原型：

- 论文 PDF：[https://arxiv.org/pdf/2603.09927](https://arxiv.org/pdf/2603.09927)
- arXiv 页面：[https://arxiv.org/abs/2603.09927](https://arxiv.org/abs/2603.09927)
- 论文标题：*How to Write to SSDs*
- 作者：Bohyun Lee, Tobias Ziegler, Viktor Leis
- 论文方向：数据库系统如何通过 out-of-place writes 降低 DB 层和 SSD 层写放大

这个原型的目的不是复现完整 ZLeanStore，而是用尽量少的代码，把论文里的核心结论量化出来：

> 数据库的写入方式会同时影响 **数据库层写放大** 和 **SSD 内部写放大**。只优化其中一层不够，应该看端到端的总写放大。

本项目不是完整数据库，也不是完整 SSD 模拟器，而是一个小型模型，用来回答：

> 如果把传统 B-tree 的原地写入改成 ZLeanStore 风格的异地写入，大概能减少多少物理 flash 写入？

---

## 0. 与论文的对应关系

本原型参考的是论文：

```text
[How to Write to SSDs](https://arxiv.org/abs/2603.09927)
Bohyun Lee, Tobias Ziegler, Viktor Leis
arXiv:2603.09927
PDF: https://arxiv.org/pdf/2603.09927
```

论文中的核心公式是：

```text
Total WAF = DB WAF × SSD WAF
```

本原型围绕这个公式做简化建模。

| 论文内容 | 本原型如何体现 |
|---|---|
| in-place B-tree 需要 doublewrite，DB WAF 约为 2 | `in-place B-tree (+DWB)` 行使用 DB WAF = 2.00 |
| in-place 写入会触发较高 SSD WAF | 使用论文中 Samsung PM9A3 的典型值 SSD WAF = 2.36 |
| naive out-of-place 可能增加 DB-GC copyback | `out-of-place (no GDT)` 行展示 DB WAF 升高 |
| GDT 按 page 预计失效时间分组，降低 DB-GC | `ZLeanStore (+GDT)` 行降低 DB-GC copyback |
| 压缩 + page packing 进一步降低写入字节数 | `ZLeanStore (+GDT+compression)` 行使用压缩率 0.42 |
| zone-aligned / NoWA / FDP 可使 SSD WAF 接近 1 | out-of-place 相关行使用 SSD WAF = 1.00 |

需要注意：论文实现的是完整的 ZLeanStore 原型；这里实现的是一个**解释性/教学性 mock 原型**，用于快速观察趋势和量化效果。

---

## 1. 对比对象

### 1.1 传统 in-place B-tree

传统 B-tree 通常采用 **原地更新（in-place update）**：

```text
同一个 page 每次修改后，都写回原来的磁盘位置
```

它有两个主要问题：

1. **doublewrite 开销**  
   为了避免 torn page，很多数据库会先把 page 写到一个安全区域，再写回最终位置。  
   所以一次用户 page 写入，数据库实际可能写两次。

2. **SSD 内部写放大**  
   SSD 不能直接覆盖 flash page，只能异地写入，再通过内部 GC 回收旧数据。  
   随机覆盖写会让 SSD 内部搬移更多数据。

---

### 1.2 ZLeanStore 风格 out-of-place 写入

ZLeanStore 风格采用 **异地写入（out-of-place write）**：

```text
page 修改后，不写回老位置，而是追加写到新位置
旧 page 先保留，等新 page 持久化后再失效
```

好处：

- 不需要 doublewrite；
- 写入更接近顺序写；
- 可以控制哪些 page 放在一起；
- 更容易适配 ZNS / FDP / NoWA 这类 SSD 写入优化。

但它也有代价：

- 旧版本 page 会变成垃圾；
- 数据库自己需要做 GC；
- 如果 GC 策略不好，可能会搬移大量仍然有效的 page。

---

## 2. 这个原型做了什么？

原型跑一个 YCSB-like 的 Zipf 写入负载，然后比较四种策略：

| 策略 | 含义 |
|---|---|
| `in-place B-tree (+DWB)` | 传统 B-tree，原地写入，并带 doublewrite buffer |
| `out-of-place (no GDT)` | 简单异地写入，但没有按生命周期分组 |
| `ZLeanStore (+GDT)` | 异地写入，并用 GDT 降低数据库 GC 搬移 |
| `ZLeanStore (+GDT+compression)` | 在 GDT 基础上加入压缩效果 |

其中：

- **DWB** = Doublewrite Buffer，双写缓冲；
- **GDT** = Grouping by Death Time，按预计失效时间分组；
- **GC** = Garbage Collection，垃圾回收；
- **WAF** = Write Amplification Factor，写放大系数。

---

## 3. 关键指标怎么理解？

### 3.1 DB WAF

```text
DB WAF = 数据库实际发出的写入量 / 用户逻辑写入量
```

例如：

- 用户只想写 1 个 page；
- 但数据库因为 doublewrite 或 GC，实际写了 2 个 page；
- 那么 DB WAF = 2。

---

### 3.2 SSD WAF

```text
SSD WAF = SSD 内部真实 flash 写入量 / 数据库发给 SSD 的写入量
```

例如：

- 数据库发给 SSD 1 个 page 写入；
- SSD 内部为了 GC，实际写了 2.36 个 page；
- 那么 SSD WAF = 2.36。

本原型没有实现完整 SSD FTL，而是使用论文中的典型观测值：

| 写入模式 | SSD WAF |
|---|---:|
| in-place 随机覆盖写 | 2.36 |
| zone-aligned out-of-place 写 | 1.00 |

---

### 3.3 Total WAF

```text
Total WAF = DB WAF × SSD WAF
```

它表示：

```text
一次用户逻辑 page 写入，最终会造成多少物理 flash page 写入
```

这是本原型最关注的指标。

---

## 4. 运行

```bash
cd zleanstore
cargo run --release
```

示例输出：

```text
engine                            DB WAF  SSD WAF  Total WAF    Flash B/op   WriteRed.
------------------------------------------------------------------------------------------------
in-place B-tree (+DWB)              2.00     2.36       4.72         19333       1.00x
out-of-place (no GDT)               6.67     1.00       6.67         27307       0.71x
out-of-place ZLeanStore (+GDT)      2.16     1.00       2.16          8834       2.19x
ZLeanStore (+GDT+compression)       0.91     1.00       0.91          3710       5.21x
```

---

## 5. 结果怎么读？

### 5.1 传统 B-tree

```text
DB WAF = 2.00
SSD WAF = 2.36
Total WAF = 4.72
```

含义：

> 用户写 1 个 page，最终 SSD flash 上大约写了 4.72 个 page。

原因：

```text
doublewrite 放大 × SSD 内部 GC 放大
= 2.00 × 2.36
= 4.72
```

---

### 5.2 简单 out-of-place 反而可能更差

```text
out-of-place (no GDT) Total WAF = 6.67
```

虽然它把 SSD WAF 降到了 1，但数据库自己的 GC 搬移太多，导致 DB WAF 很高。

这说明：

> 仅仅改成异地写入不够，还必须控制数据库层 GC。

---

### 5.3 加上 GDT 后明显改善

```text
ZLeanStore (+GDT) Total WAF = 2.16
```

GDT 的作用是：

```text
把预计差不多时间失效的 page 放到一起
```

这样回收一个 zone 时，里面大多数 page 都已经失效，需要搬移的有效 page 更少。

---

### 5.4 再加压缩后效果最好

```text
ZLeanStore (+GDT+compression) Total WAF = 0.91
```

因为压缩让每次写入的字节数变少，所以端到端 flash 写入量可以低于用户原始数据量。

相对传统 B-tree：

```text
物理 flash 写入减少约 5.21×
```

---

## 6. 图表

这些图片是已经生成好的静态图片，只给 README 使用，统一放在：

```text
README.assets/
```

### 6.1 Total WAF

越低越好。

![Total WAF](README.assets/total-waf.png)

---

### 6.2 物理 flash 写入减少倍数

越高越好。

![Flash write reduction](README.assets/flash-write-reduction.png)

---

### 6.3 DB WAF 与 SSD WAF 分量

这张图说明 DB 层和 SSD 层都会造成写放大。

![DB WAF and SSD WAF components](README.assets/waf-components.png)

---

### 6.4 DB-GC copyback

这张图展示 GDT 如何减少数据库 GC 搬移。

![DB GC copyback](README.assets/db-gc-copyback.png)

---

### 6.5 明细表

![Detailed metrics table](README.assets/metrics-table.png)

---

## 7. 文件结构

```text
zleanstore/
├── Cargo.toml
├── README.md
├── README.assets/
│   ├── total-waf.png              # Total WAF
│   ├── flash-write-reduction.png  # 写入减少倍数
│   ├── waf-components.png         # DB/SSD WAF 分量
│   ├── db-gc-copyback.png         # DB-GC copyback
│   └── metrics-table.png          # 明细表
└── src/
    ├── main.rs                    # 实验入口
    ├── engine.rs                  # 写入策略模型
    ├── ssd.rs                     # mock SSD 写入计数器
    └── workload.rs                # Zipf workload 生成器
```

---

## 8. 注意事项

这个原型的目标是**量化和解释趋势**，不是复现完整 ZLeanStore。

简化点包括：

- 没有实现完整 B-tree；
- 没有实现完整 SSD FTL；
- SSD WAF 使用论文中的典型观测值；
- DB-GC copyback 使用解析模型估计；
- 压缩使用固定压缩率 0.42。

因此，它适合用来理解：

```text
为什么写入策略会影响 SSD 寿命和吞吐
为什么 naive out-of-place 不够
为什么 GDT 和压缩能显著降低写放大
```
