//! 字节级 BPE 分词器，对照《动手学深度学习》（D2L）8.2「从文本到词元」
//! 的 8.2.3「字节对编码」与 8.2.4「特殊词元」。
//!
//! 与 `bpe.rs` 中 18.6.2 的字符级玩具实现相比，这里把基础字母表下沉到 256 个单字节：
//! 任何字符串都能无损拆成字节，所以不会出现未登录输入。每次合并得到的词元用整数编号
//! 表示，编号同时就是合并的“秩”——编码时反复应用秩最低的合并，因此词元化器完全由
//! 合并表定义。
//!
//! 与 D2L 代码的对应关系：
//!
//! | D2L (Python)               | 本模块 (Rust)                             |
//! |----------------------------|-------------------------------------------|
//! | `BPETokenizer.__init__`    | `BpeTokenizer::new` / `with_gpt2_pattern` |
//! | `merges` / `vocab`         | `merges()` / `vocab()`                    |
//! | `pad` / `bos` / `eos`      | `pad()` / `bos()` / `eos()`               |
//! | `_chunks`                  | `chunks`（GPT-2 预分词见 `gpt2_chunks`）  |
//! | `_merge`                   | `merge`                                   |
//! | `train`                    | `BpeTokenizer::train`                     |
//! | `_encode_chunk` / `encode` | `encode_chunk` / `encode`                 |
//! | `decode`                   | `BpeTokenizer::decode`                    |
//!
//! 与 Python 版的几处差异：
//!
//! 1. Python 的 `max(pairs, key=pairs.get)` 在频次并列时取 dict 中最先插入的键，
//!    而 `HashMap` 遍历无序，所以额外记录每个符号对首次出现的序号；语料块也要按
//!    首次出现的顺序排列，否则计数顺序不确定。
//! 2. D2L 的 `byte_ids` 只在载入 GPT-2 的字节置换时才有意义，从零训练时恒等，这里省略。
//! 3. Rust 标准库没有正则引擎，预分词按 GPT-2 模式的五条分支手写（见 `gpt2_chunks`）。

use std::cmp::Reverse;
use std::collections::HashMap;

/// 词元编号。0..=255 是原始字节，其后依次是每次合并产生的新词元，
/// 特殊词元排在 `vocab_size` 之上。
pub type TokenId = u32;

/// 对应 D2L 的 `_merge`：把 `ids` 中每一处相邻的 `pair` 替换成 `new_id`。
///
/// 从左到右扫描，匹配到就前进两步，所以不会重叠替换：
/// `aaa` 上的 `(a, a)` 只合并最左边的一处。
fn merge(ids: &[TokenId], pair: (TokenId, TokenId), new_id: TokenId) -> Vec<TokenId> {
    let mut out = Vec::with_capacity(ids.len());
    let mut i = 0;
    while i < ids.len() {
        if ids[i] == pair.0 && ids.get(i + 1) == Some(&pair.1) {
            out.push(new_id);
            i += 2;
        } else {
            out.push(ids[i]);
            i += 1;
        }
    }
    out
}

/// 对应 D2L 的 `BPETokenizer.GPT2_PATTERN` 与 `_chunks` 中的 `regex.findall`。
///
/// ```text
/// 's|'t|'re|'ve|'m|'ll|'d   常见英文缩写，单独切出
/// | ?\p{L}+                 一段字母，连同前导空格
/// | ?\p{N}+                 一段数字，连同前导空格
/// | ?[^\s\p{L}\p{N}]+       一段标点或其他符号，连同前导空格
/// |\s+(?!\S)|\s+            剩下的空白
/// ```
///
/// Rust 标准库没有正则引擎（`regex` crate 也不支持 `(?!\S)` 这样的环视），
/// 所以按五条分支的先后顺序手写扫描：每轮从当前位置出发，按分支顺序尝试，
/// 命中就取尽可能长的匹配，语义与 Python 的 `regex.findall` 一致。
/// 字符类用标准库近似：`is_alphabetic` 对应 `\p{L}`（略宽，包含部分组合用变音符号），
/// `is_numeric` 恰好是 `\p{N}`，`is_whitespace` 是 `\s`。
pub fn gpt2_chunks(text: &str) -> Vec<&str> {
    let mut chunks = Vec::new();
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let len = chunk_len(first, rest);
        chunks.push(&rest[..len]);
        rest = &rest[len..];
    }
    chunks
}

/// 从 `s` 开头切出第一个块，返回它的字节长度；`first` 是 `s` 的第一个字符。
fn chunk_len(first: char, s: &str) -> usize {
    // 分支 1：常见英文缩写
    if first == '\'' {
        for suffix in ["s", "t", "re", "ve", "m", "ll", "d"] {
            if s[1..].starts_with(suffix) {
                return 1 + suffix.len();
            }
        }
    }

    // 分支 2-4：可选的前导空格 + 一段同类字符。
    // 前导空格是字面的 ' '，只有它后面确实是一段同类字符时才会被吃掉。
    let offset = if first == ' ' { 1 } else { 0 };
    if let Some(next) = s[offset..].chars().next() {
        for class in [char::is_alphabetic, char::is_numeric, is_other] {
            if class(next) {
                return s[offset..]
                    .char_indices()
                    .find(|(_, c)| !class(*c))
                    .map_or(s.len(), |(i, _)| offset + i);
            }
        }
    }

    // 分支 5-6：一段空白字符。`\s+(?!\S)` 要求匹配之后不能紧跟非空白字符：
    // 空白一直延续到文本末尾时整段匹配；否则只能匹配到最后一个空白字符之前，
    // 把它留给下一块作前导空格。整段只有一个空白字符时该分支匹配失败，由 `\s+` 兜底。
    let mut run_end = s.len();
    let mut last_start = 0;
    for (i, c) in s.char_indices() {
        if !c.is_whitespace() {
            run_end = i;
            break;
        }
        last_start = i;
    }
    if run_end == s.len() || last_start == 0 {
        run_end
    } else {
        last_start
    }
}

/// ` ?[^\s\p{L}\p{N}]+` 中的字符类：既不是空白，也不是字母或数字。
fn is_other(c: char) -> bool {
    !c.is_whitespace() && !c.is_alphabetic() && !c.is_numeric()
}

/// D2L 8.2.3.5 统计跨词边界词元时用的条件 `b' ' in v.strip(b' ')`：
/// 词元去掉首尾空格后仍含空格。
pub fn crosses_word_boundary(token: &[u8]) -> bool {
    let start = token.iter().position(|&b| b != b' ').unwrap_or(token.len());
    let end = token
        .iter()
        .rposition(|&b| b != b' ')
        .map_or(start, |i| i + 1);
    token[start..end].contains(&b' ')
}

/// 字节级 BPE 分词器。
pub struct BpeTokenizer {
    vocab_size: usize,
    /// D2L 的 `pattern`：训练和编码之前是否先按 GPT-2 正则预分词
    pretokenize: bool,
    /// D2L 的 `merges`：被合并的相邻编号对 -> 新编号
    merges: HashMap<(TokenId, TokenId), TokenId>,
    /// D2L 的 `vocab`：编号 -> 词元的字节串。下标就是编号，0..=255 是单字节
    vocab: Vec<Vec<u8>>,
    /// D2L 的 `specials`：特殊词元，编号是 `vocab_size + 下标`
    specials: Vec<&'static str>,
}

impl BpeTokenizer {
    /// 对应 D2L 的 `BPETokenizer(vocab_size, pattern=None)`。
    /// `vocab_size` 是目标词表大小，训练时学习 `vocab_size - 256` 次合并。
    pub fn new(vocab_size: usize) -> Self {
        Self {
            vocab_size,
            pretokenize: false,
            merges: HashMap::new(),
            vocab: (0..=255u8).map(|b| vec![b]).collect(),
            specials: vec!["<pad>", "<bos>", "<eos>"],
        }
    }

    /// 对应 D2L 的 `pattern=BPETokenizer.GPT2_PATTERN`：训练和编码前先预分词，
    /// 合并不会跨越块的边界。
    pub fn with_gpt2_pattern(mut self) -> Self {
        self.pretokenize = true;
        self
    }

    /// 对应 D2L 的 `_chunks`：没有预分词时，整段文本就是单独一块。
    fn chunks<'a>(&self, text: &'a str) -> Vec<&'a str> {
        if self.pretokenize {
            gpt2_chunks(text)
        } else {
            vec![text]
        }
    }

    /// 对应 D2L 的 `train`：按频次从高到低学习 `vocab_size - 256` 次合并。
    pub fn train(&mut self, text: &str) {
        // D2L: chunk_freq = collections.Counter(self._chunks(text))
        // 相同的块只保留一份，并按出现次数加权计数。
        // Counter 保持首次出现的顺序，HashMap 不保持，所以另用一个 Vec 记录顺序。
        let mut chunk_freq: HashMap<&str, u64> = HashMap::new();
        let mut chunk_order: Vec<&str> = Vec::new();
        for chunk in self.chunks(text) {
            match chunk_freq.get_mut(chunk) {
                Some(freq) => *freq += 1,
                None => {
                    chunk_freq.insert(chunk, 1);
                    chunk_order.push(chunk);
                }
            }
        }
        let mut seqs: Vec<(Vec<TokenId>, u64)> = chunk_order
            .iter()
            .map(|chunk| {
                let ids = chunk.as_bytes().iter().map(|&b| b as TokenId).collect();
                (ids, chunk_freq[chunk])
            })
            .collect();

        for new_id in 256..self.vocab_size as TokenId {
            // 统计全部相邻对；一个出现 w 次的块贡献 w 次
            let mut pairs: HashMap<(TokenId, TokenId), (u64, usize)> = HashMap::new();
            let mut seen = 0;
            for (seq, w) in &seqs {
                for pair in seq.windows(2) {
                    let key = (pair[0], pair[1]);
                    match pairs.get_mut(&key) {
                        Some((count, _)) => *count += w,
                        None => {
                            pairs.insert(key, (*w, seen));
                            seen += 1;
                        }
                    }
                }
            }
            // D2L: if not pairs: break  /  pair = max(pairs, key=pairs.get)
            // 频次并列时取最先出现的对：Reverse 让序号小的在 max_by_key 中胜出
            let Some((pair, _)) = pairs
                .into_iter()
                .max_by_key(|(_, (count, order))| (*count, Reverse(*order)))
            else {
                break; // 没有相邻对了
            };
            self.merges.insert(pair, new_id);
            let mut bytes = self.vocab[pair.0 as usize].clone();
            bytes.extend_from_slice(&self.vocab[pair.1 as usize]);
            self.vocab.push(bytes);
            seqs = seqs
                .iter()
                .map(|(seq, w)| (merge(seq, pair, new_id), *w))
                .collect();
        }
    }

    /// 对应 D2L 的 `_encode_chunk`：从原始字节出发，反复应用秩最低的合并。
    fn encode_chunk(&self, bytes: &[u8]) -> Vec<TokenId> {
        let mut ids: Vec<TokenId> = bytes.iter().map(|&b| b as TokenId).collect();
        while ids.len() > 1 {
            // D2L: pair = min(zip(ids, ids[1:]),
            //                  key=lambda p: self.merges.get(p, float('inf')))
            // 秩相同时取最靠左的相邻对，min_by_key 与 Python 的 min 行为一致
            let best = ids
                .windows(2)
                .filter_map(|pair| {
                    self.merges
                        .get(&(pair[0], pair[1]))
                        .map(|&new_id| ((pair[0], pair[1]), new_id))
                })
                .min_by_key(|&(_, new_id)| new_id);
            let Some((pair, new_id)) = best else {
                break; // 没有任何相邻对出现在合并表中
            };
            ids = merge(&ids, pair, new_id);
        }
        ids
    }

    /// 对应 D2L 的 `encode(text, allow_special=False)`：特殊词元字符串按普通字节处理。
    pub fn encode(&self, text: &str) -> Vec<TokenId> {
        self.chunks(text)
            .into_iter()
            .flat_map(|chunk| self.encode_chunk(chunk.as_bytes()))
            .collect()
    }

    /// 对应 D2L 的 `encode(text, allow_special=True)`：特殊词元字符串编码成它们的控制编号。
    pub fn encode_with_specials(&self, text: &str) -> Vec<TokenId> {
        let mut ids = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            // D2L 用 regex.split 按特殊词元切分；这里找最靠前的那个（并列时取较长的）
            let found = self
                .specials
                .iter()
                .enumerate()
                .filter_map(|(i, special)| rest.find(*special).map(|pos| (pos, *special, i)))
                .min_by_key(|(pos, special, _)| (*pos, Reverse(special.len())));
            match found {
                Some((pos, special, i)) => {
                    ids.extend(self.encode(&rest[..pos]));
                    ids.push((self.vocab_size + i) as TokenId);
                    rest = &rest[pos + special.len()..];
                }
                None => {
                    ids.extend(self.encode(rest));
                    break;
                }
            }
        }
        ids
    }

    /// 对应 D2L 的 `decode`：把每个编号的字节串连接起来，再按 UTF-8 解码。
    /// `String::from_utf8_lossy` 对应 Python 的 `errors='replace'`。
    pub fn decode(&self, ids: &[TokenId]) -> String {
        let mut bytes = Vec::new();
        for &id in ids {
            match self.vocab.get(id as usize) {
                Some(token) => bytes.extend_from_slice(token),
                None => {
                    bytes.extend_from_slice(self.specials[id as usize - self.vocab_size].as_bytes())
                }
            }
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// 对应 D2L 的 `__len__`：`vocab_size + len(specials)`，即全部编号的个数。
    pub fn len(&self) -> usize {
        self.vocab_size + self.specials.len()
    }

    /// 对应 D2L 的 `pad` / `bos` / `eos` 属性。
    pub fn pad(&self) -> TokenId {
        self.special_id("<pad>")
    }

    pub fn bos(&self) -> TokenId {
        self.special_id("<bos>")
    }

    pub fn eos(&self) -> TokenId {
        self.special_id("<eos>")
    }

    fn special_id(&self, name: &str) -> TokenId {
        let i = self
            .specials
            .iter()
            .position(|special| *special == name)
            .expect("默认的特殊词元一定存在");
        (self.vocab_size + i) as TokenId
    }

    /// 对应 D2L 的 `vocab`：编号 -> 词元的字节串。
    pub fn vocab(&self) -> &[Vec<u8>] {
        &self.vocab
    }

    /// 对应 D2L 的 `merges`：按合并秩（编号）升序返回，等价于 dict 的插入顺序。
    pub fn merges(&self) -> Vec<((TokenId, TokenId), TokenId)> {
        let mut merges: Vec<_> = self
            .merges
            .iter()
            .map(|(&pair, &new_id)| (pair, new_id))
            .collect();
        merges.sort_by_key(|&(_, new_id)| new_id);
        merges
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOY: &str = "hug pug pun bun hugs hug hug pug";

    fn toy() -> BpeTokenizer {
        let mut tok = BpeTokenizer::new(256 + 3);
        tok.train(TOY);
        tok
    }

    fn token_bytes(tok: &BpeTokenizer, ids: &[TokenId]) -> Vec<Vec<u8>> {
        ids.iter()
            .map(|&id| tok.vocab()[id as usize].clone())
            .collect()
    }

    #[test]
    fn toy_merges_match_the_hand_trace() {
        let tok = toy();
        let merges: Vec<(Vec<u8>, Vec<u8>, Vec<u8>)> = tok
            .merges()
            .iter()
            .map(|&((a, b), new_id)| {
                (
                    tok.vocab()[a as usize].clone(),
                    tok.vocab()[b as usize].clone(),
                    tok.vocab()[new_id as usize].clone(),
                )
            })
            .collect();
        assert_eq!(
            merges,
            [
                (b"u".to_vec(), b"g".to_vec(), b"ug".to_vec()),
                (b"h".to_vec(), b"ug".to_vec(), b"hug".to_vec()),
                (b"hug".to_vec(), b" ".to_vec(), b"hug ".to_vec()),
            ]
        );
    }

    #[test]
    fn encoding_replays_merges_by_rank() {
        let tok = toy();
        assert_eq!(
            token_bytes(&tok, &tok.encode("hugs")),
            [b"hug".to_vec(), b"s".to_vec()]
        );
        assert_eq!(
            token_bytes(&tok, &tok.encode("bun")),
            [b"b".to_vec(), b"u".to_vec(), b"n".to_vec()]
        );
        assert_eq!(tok.decode(&tok.encode("hug pug hugs")), "hug pug hugs");
    }

    #[test]
    fn merge_does_not_overlap() {
        assert_eq!(merge(&[1, 1, 1], (1, 1), 9), [9, 1]);
    }

    #[test]
    fn gpt2_pre_tokenization() {
        assert_eq!(
            gpt2_chunks("The traveller's clock struck 12,345 times."),
            [
                "The",
                " traveller",
                "'s",
                " clock",
                " struck",
                " 12",
                ",",
                "345",
                " times",
                "."
            ]
        );
        // 两个空格：前一个单独成块，后一个作为下一个词的前导空格
        assert_eq!(gpt2_chunks("a  b"), ["a", " ", " b"]);
        // 换行不是字面空格，不会被下一个词吸收
        assert_eq!(gpt2_chunks("a\n\nb"), ["a", "\n", "\n", "b"]);
        // 空白延续到文本末尾时整段成块
        assert_eq!(gpt2_chunks("hi  "), ["hi", "  "]);
        let text = "Hello, naïve café: 你好 🚀 12,345";
        assert_eq!(gpt2_chunks(text).concat(), text);
    }

    #[test]
    fn special_tokens_sit_above_the_bpe_range() {
        let tok = toy();
        assert_eq!((tok.pad(), tok.bos(), tok.eos()), (259, 260, 261));
        assert_eq!(tok.len(), 256 + 3 + 3);
        // 默认把 "<bos>" 当作普通字节
        let plain = tok.encode("<bos>");
        assert!(plain.iter().all(|&id| id < 256));
        assert_eq!(tok.decode(&plain), "<bos>");
        // 显式允许时才编码成控制编号
        assert_eq!(tok.encode_with_specials("<bos>"), [260]);
        assert_eq!(tok.decode(&tok.encode_with_specials("<bos>hi")), "<bos>hi");
    }

    #[test]
    fn decode_replaces_invalid_utf8() {
        let tok = toy();
        // 0xE4 是汉字在 UTF-8 中的首字节，单独出现时不合法
        assert_eq!(tok.decode(&[0xE4]), "\u{FFFD}");
    }

    #[test]
    fn round_trips_any_text() {
        let mut tok = BpeTokenizer::new(300).with_gpt2_pattern();
        tok.train("Hello, naïve café: 你好 🚀 12,345 times. The traveller's clock");
        for text in [
            "Hello, naïve café: 你好 🚀 12,345 times.",
            "",
            "zzz",
            "  \n\t ",
            "<eos>",
        ] {
            assert_eq!(tok.decode(&tok.encode(text)), text);
        }
    }

    #[test]
    fn pre_tokenization_keeps_merges_inside_chunks() {
        let mut tok = BpeTokenizer::new(300).with_gpt2_pattern();
        tok.train(TOY);
        assert!(
            tok.vocab()[256..]
                .iter()
                .all(|token| !crosses_word_boundary(token))
        );
        // 预分词后空格总在块首，学到的词元不会以空格结尾
        assert!(
            tok.vocab()[256..]
                .iter()
                .all(|token| !token.ends_with(b" "))
        );
        // 不预分词时，第三次合并把词和尾随空格粘在了一起
        let mut unconstrained = BpeTokenizer::new(256 + 3);
        unconstrained.train(TOY);
        assert_eq!(unconstrained.vocab()[258].as_slice(), b"hug ");
    }
}
