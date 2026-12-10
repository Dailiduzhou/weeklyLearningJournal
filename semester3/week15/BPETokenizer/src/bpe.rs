//! 字节对编码（BPE）分词器，对照《动手学深度学习》（D2L）18.6.2「字节对编码」
//! （旧版章节编号为 14.6.1）。
//!
//! BPE 对训练语料做统计分析：从长度为 1 的符号出发，迭代合并出现最频繁的
//! 相邻符号对，得到越来越长的符号（子词）。合并只在词内进行，不考虑跨越词边界的
//! 符号对。训练完成后，用学到的符号表把新词贪心地切成尽量长的子词。
//!
//! 与 D2L 代码的对应关系：
//!
//! | D2L (Python)        | 本模块 (Rust)                  |
//! |---------------------|--------------------------------|
//! | `symbols`           | `BpeTokenizer::symbols`        |
//! | `token_freqs`       | `TokenFreqs`                   |
//! | `get_max_freq_pair` | `get_max_freq_pair`            |
//! | `merge_symbols`     | `BpeTokenizer::merge_symbols`  |
//! | `segment_BPE`       | `BpeTokenizer::segment`        |
//!
//! 两处表示上的差异：
//!
//! 1. D2L 用空格分隔的字符串表示词内的符号序列（如 `"f a s t _"`），空格充当分隔符；
//!    这里直接用 `Vec<String>` 保存符号序列，省去拼接和再切分。
//! 2. Python 的 `max(pairs, key=pairs.get)` 在频次并列时返回 dict 中最先插入的键；
//!    Rust 的 `HashMap` 遍历顺序不确定，所以额外记录每个符号对首次出现的序号来复现这一规则。

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

/// D2L 的 `token_freqs`：键是词内的符号序列，值是该词在语料中的频次。
///
/// 用 `Vec` 而不是 `HashMap`，是为了保留插入顺序：它决定了频次并列时选哪个符号对，
/// 也决定了训练后各词切分结果的排列顺序。
pub type TokenFreqs = Vec<(Vec<String>, u32)>;

/// 对应 D2L 中构造 `token_freqs` 的代码单元：
/// `token_freqs[' '.join(list(token))] = raw_token_freqs[token]`，
/// 即把每个词拆成单字符符号（词尾的 `_` 也是其中之一）。
pub fn init_token_freqs(raw_token_freqs: &[(&str, u32)]) -> TokenFreqs {
    raw_token_freqs
        .iter()
        .map(|(token, freq)| (token.chars().map(|c| c.to_string()).collect(), *freq))
        .collect()
}

/// 对应 D2L 的 `get_max_freq_pair`：返回词内出现最频繁的相邻符号对。
///
/// Python 版用 `collections.defaultdict(int)` 累加每个符号对的加权频次，
/// 再用 `max(pairs, key=pairs.get)` 取最大值。这里有两处改写：
///
/// - `token.split()` 后按下标取相邻两个符号，对应切片上的 `windows(2)`；
/// - Python 的 `max` 在频次并列时返回最先插入 dict 的键，而 `HashMap` 的遍历顺序是随机的，
///   所以值的第二项记录符号对首次出现的序号，并用 `Reverse` 让序号小的优先。
///
/// 语料中已没有相邻符号对时返回 `None`（Python 版此时 `max` 会抛 `ValueError`）。
fn get_max_freq_pair(token_freqs: &TokenFreqs) -> Option<(String, String)> {
    // 键是相邻符号对，值是 (加权频次, 首次出现序号)
    let mut pairs: HashMap<(&str, &str), (u32, usize)> = HashMap::new();
    for (symbols, freq) in token_freqs {
        for pair in symbols.windows(2) {
            let key = (pair[0].as_str(), pair[1].as_str());
            match pairs.get_mut(&key) {
                Some((count, _)) => *count += *freq,
                None => {
                    let order = pairs.len();
                    pairs.insert(key, (*freq, order));
                }
            }
        }
    }
    pairs
        .into_iter()
        .max_by_key(|(_, (count, order))| (*count, Reverse(*order)))
        .map(|(pair, _)| (pair.0.to_owned(), pair.1.to_owned()))
}

/// BPE 分词器：保存符号表 `symbols`，以及训练时每次选出的符号对。
pub struct BpeTokenizer {
    symbols: Vec<String>,
    merges: Vec<(String, String)>,
}

impl BpeTokenizer {
    /// 对应 D2L 的初始 `symbols`：26 个小写字母、词尾符号 `_` 和未知符号 `[UNK]`。
    pub fn new() -> Self {
        let mut symbols: Vec<String> = ('a'..='z').map(|c| c.to_string()).collect();
        symbols.push("_".to_owned());
        symbols.push("[UNK]".to_owned());
        Self {
            symbols,
            merges: Vec::new(),
        }
    }

    /// 对应 D2L 的 `num_merges` 合并循环：每轮找出最频繁的相邻符号对并合并。
    ///
    /// `token_freqs` 传入初始的符号序列，函数消费它并返回合并结束后的版本，
    /// 对应 Python 中反复重新绑定 `token_freqs` 的写法。
    pub fn train(&mut self, mut token_freqs: TokenFreqs, num_merges: usize) -> TokenFreqs {
        for _ in 0..num_merges {
            let Some(max_freq_pair) = get_max_freq_pair(&token_freqs) else {
                break; // 每个词都只剩一个符号，没有可合并的符号对了
            };
            token_freqs = self.merge_symbols((&max_freq_pair.0, &max_freq_pair.1), &token_freqs);
            self.merges.push(max_freq_pair);
        }
        token_freqs
    }

    /// 对应 D2L 的 `merge_symbols`：把 `max_freq_pair` 合并成新符号加入符号表，
    /// 并返回合并后的 `token_freqs`。
    ///
    /// Python 版把符号序列写成空格分隔的字符串后直接
    /// `token.replace(' '.join(pair), ''.join(pair))`；`replace` 的语义是从左到右、
    /// 不重叠地替换所有出现位置，下面的下标扫描实现的是同一语义。
    fn merge_symbols(
        &mut self,
        max_freq_pair: (&str, &str),
        token_freqs: &TokenFreqs,
    ) -> TokenFreqs {
        let (left, right) = max_freq_pair;
        let merged = format!("{left}{right}");
        self.symbols.push(merged.clone());

        let mut new_token_freqs = TokenFreqs::with_capacity(token_freqs.len());
        for (symbols, freq) in token_freqs {
            let mut new_symbols = Vec::with_capacity(symbols.len());
            let mut i = 0;
            while i < symbols.len() {
                if symbols[i] == left && symbols.get(i + 1).is_some_and(|s| s == right) {
                    new_symbols.push(merged.clone());
                    i += 2;
                } else {
                    new_symbols.push(symbols[i].clone());
                    i += 1;
                }
            }
            new_token_freqs.push((new_symbols, *freq));
        }
        new_token_freqs
    }

    /// 对应 D2L 的 `segment_BPE`：用符号表把每个词贪心地切成尽量长的子词。
    ///
    /// 从词首开始，先尝试整个词，再不断缩短候选子串；一旦命中符号表就输出该符号，
    /// 并从它之后继续。如果某个位置连长度为 1 的符号都匹配不上，D2L 的做法是把
    /// 该位置到词尾的剩余部分整体记为一个 `[UNK]`。
    ///
    /// 返回值用空格连接各子词，对应 Python 的 `' '.join(cur_output)`。
    pub fn segment(&self, tokens: &[&str]) -> Vec<String> {
        // Python 的 `token[start: end] in symbols` 是对 list 的线性查找，
        // 这里先建 HashSet，把成员判断降到 O(1)。
        let vocab: HashSet<&str> = self.symbols.iter().map(String::as_str).collect();
        tokens
            .iter()
            .map(|token| {
                // Python 的 str 按字符下标切片；Rust 的 &str 按字节切片，
                // 直接用字节下标会在多字节字符处 panic，所以先转成 Vec<char>。
                let chars: Vec<char> = token.chars().collect();
                let (mut start, mut end) = (0, chars.len());
                let mut cur_output: Vec<&str> = Vec::new();
                while start < chars.len() && start < end {
                    let candidate: String = chars[start..end].iter().collect();
                    match vocab.get(candidate.as_str()) {
                        Some(symbol) => {
                            cur_output.push(symbol);
                            start = end;
                            end = chars.len();
                        }
                        None => end -= 1,
                    }
                }
                if start < chars.len() {
                    cur_output.push("[UNK]");
                }
                cur_output.join(" ")
            })
            .collect()
    }

    /// 当前符号表：初始符号加上每次合并产生的新符号。
    pub fn symbols(&self) -> &[String] {
        &self.symbols
    }

    /// 训练中每次合并选出的符号对，按学习顺序排列。
    pub fn merges(&self) -> &[(String, String)] {
        &self.merges
    }
}

impl Default for BpeTokenizer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 用 D2L 的玩具语料训练 10 轮，返回分词器和训练后的 `token_freqs`。
    fn trained() -> (BpeTokenizer, TokenFreqs) {
        let raw_token_freqs = [("fast_", 4), ("faster_", 3), ("tall_", 5), ("taller_", 4)];
        let mut tokenizer = BpeTokenizer::new();
        let token_freqs = tokenizer.train(init_token_freqs(&raw_token_freqs), 10);
        (tokenizer, token_freqs)
    }

    fn keys(token_freqs: &TokenFreqs) -> Vec<String> {
        token_freqs
            .iter()
            .map(|(symbols, _)| symbols.join(" "))
            .collect()
    }

    #[test]
    fn initial_token_freqs_are_single_characters() {
        let raw_token_freqs = [("fast_", 4), ("faster_", 3), ("tall_", 5), ("taller_", 4)];
        assert_eq!(
            keys(&init_token_freqs(&raw_token_freqs)),
            ["f a s t _", "f a s t e r _", "t a l l _", "t a l l e r _"]
        );
    }

    #[test]
    fn merges_follow_d2l_order() {
        let (tokenizer, _) = trained();
        let merges: Vec<(&str, &str)> = tokenizer
            .merges()
            .iter()
            .map(|(left, right)| (left.as_str(), right.as_str()))
            .collect();
        assert_eq!(
            merges,
            [
                ("t", "a"),
                ("ta", "l"),
                ("tal", "l"),
                ("f", "a"),
                ("fa", "s"),
                ("fas", "t"),
                ("e", "r"),
                ("er", "_"),
                ("tall", "_"),
                ("fast", "_"),
            ]
        );
    }

    #[test]
    fn each_merge_adds_one_symbol() {
        let (tokenizer, _) = trained();
        let symbols = tokenizer.symbols();
        assert_eq!(symbols.len(), 38);
        let learned: Vec<&str> = symbols[28..].iter().map(String::as_str).collect();
        assert_eq!(
            learned,
            [
                "ta", "tal", "tall", "fa", "fas", "fast", "er", "er_", "tall_", "fast_"
            ]
        );
    }

    #[test]
    fn training_corpus_is_split_into_subwords() {
        let (_, token_freqs) = trained();
        assert_eq!(
            keys(&token_freqs),
            ["fast_", "fast er_", "tall_", "tall er_"]
        );
    }

    #[test]
    fn segments_unseen_words_greedily() {
        let (tokenizer, _) = trained();
        assert_eq!(
            tokenizer.segment(&["tallest_", "fatter_"]),
            ["tall e s t _", "fa t t er_"]
        );
    }

    #[test]
    fn unsegmentable_suffix_becomes_unk() {
        let (tokenizer, _) = trained();
        assert_eq!(tokenizer.segment(&["fast!"]), ["fast [UNK]"]);
    }

    #[test]
    fn training_stops_when_no_pairs_are_left() {
        let raw_token_freqs = [("fast_", 4), ("faster_", 3), ("tall_", 5), ("taller_", 4)];
        let mut tokenizer = BpeTokenizer::new();
        tokenizer.train(init_token_freqs(&raw_token_freqs), 100);
        // 12 轮之后每个词都只剩一个符号，再请求合并也不会 panic
        assert_eq!(tokenizer.merges().len(), 12);
    }
}
