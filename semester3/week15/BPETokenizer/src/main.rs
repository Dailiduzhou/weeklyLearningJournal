//! 复现 D2L 两节中 BPE 的输出，便于和书中的结果逐项对照：
//! 8.2「从文本到词元」的字节级 `BPETokenizer`（`text_sequence` 模块），
//! 以及 18.6.2「字节对编码」的字符级玩具实现（`bpe` 模块）。

mod bpe;
mod text_sequence;

use bpe::{TokenFreqs, init_token_freqs};
use text_sequence::{BpeTokenizer, TokenId, crosses_word_boundary, gpt2_chunks};

fn main() {
    // 第一个参数是《时光机器》原文的路径（可选）
    let path = std::env::args().nth(1);
    let raw_text = path.map(|path| {
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {path} 失败: {e}"))
    });

    println!("== D2L 8.2 从文本到词元：字节级 BPETokenizer ==");
    demo_text_sequence(raw_text.as_deref());
    println!();
    println!("== D2L 18.6.2 字节对编码：字符级玩具实现 ==");
    demo_subword_embedding();
}

/// D2L 8.2.3–8.2.4：玩具语料上的训练、编码、解码，以及《时光机器》上的实验。
/// 传入《时光机器》原文，才能复现 8.2.3.4 起的输出。
fn demo_text_sequence(raw_text: Option<&str>) {
    // 8.2.3.2 玩具语料上训练三次合并（vocab_size=256 + 3）
    let mut toy_tok = BpeTokenizer::new(256 + 3);
    toy_tok.train("hug pug pun bun hugs hug hug pug");
    for ((a, b), new_id) in toy_tok.merges() {
        println!(
            "{} + {} -> {}",
            py_bytes(&toy_tok.vocab()[a as usize]),
            py_bytes(&toy_tok.vocab()[b as usize]),
            py_bytes(&toy_tok.vocab()[new_id as usize])
        );
    }

    // 8.2.3.3 编码与解码
    let ids = toy_tok.encode("hugs");
    println!("{}", py_bytes_list(&token_bytes(&toy_tok, &ids)));
    let ids = toy_tok.encode("bun");
    println!("{}", py_bytes_list(&token_bytes(&toy_tok, &ids)));
    println!("{}", toy_tok.decode(&toy_tok.encode("hug pug hugs")));

    // 8.2.3.5 GPT-2 预分词正则切出的块
    println!(
        "{:?}",
        gpt2_chunks("The traveller's clock struck 12,345 times.")
    );

    // 8.2.4 特殊词元
    show_specials(&toy_tok);

    let Some(raw_text) = raw_text else {
        println!("（传入 timemachine.txt 的路径，可继续复现 8.2.3.4 起的输出）");
        return;
    };

    // 8.2.3.4 在未经规范化的原始文本上训练 1024 词元的词表
    let mut tok = BpeTokenizer::new(1024);
    tok.train(raw_text);
    let merged_ids: Vec<TokenId> = tok.merges().iter().map(|&(_, new_id)| new_id).collect();
    let merged = token_bytes(&tok, &merged_ids);
    println!("first: {}", py_bytes_list(&merged[..8]));
    println!("last:  {}", py_bytes_list(&merged[merged.len() - 8..]));
    let ids = tok.encode("The Time Traveller smiled. Are you sure?");
    println!(
        "{} tokens: {}",
        ids.len(),
        py_bytes_list(&token_bytes(&tok, &ids))
    );

    // 8.2.3.5 无约束的训练会学出跨越词边界的词元
    let crossers = cross_boundary_tokens(&tok);
    println!(
        "{} tokens cross a word boundary, e.g. {:?}",
        crossers.len(),
        &crossers[..8]
    );

    // 8.2.3.5 预分词之后，合并只在块内进行
    let mut bpe = BpeTokenizer::new(1024).with_gpt2_pattern();
    bpe.train(raw_text);
    println!(
        "boundary-crossing tokens now: {}",
        cross_boundary_tokens(&bpe).len()
    );
    let first_merges: Vec<TokenId> = bpe.merges().iter().take(6).map(|&(_, id)| id).collect();
    println!(
        "first merges: {}",
        py_bytes_list(&token_bytes(&bpe, &first_merges))
    );

    // 8.2.4 特殊词元
    show_specials(&bpe);
}

/// D2L 8.2.4：默认把特殊词元字符串当作普通字节，显式允许时才编码成控制编号。
fn show_specials(tok: &BpeTokenizer) {
    let text = "<bos>the time machine";
    println!("as plain text:   {:?}", tok.encode(text));
    println!("as control code: {:?}", tok.encode_with_specials(text));
    println!(
        "pad/bos/eos ids: {} {} {} | len: {}",
        tok.pad(),
        tok.bos(),
        tok.eos(),
        tok.len()
    );
}

/// D2L 的 `[tok.vocab[i] for i in ids]`：把编号换回词元的字节串。
fn token_bytes(tok: &BpeTokenizer, ids: &[TokenId]) -> Vec<Vec<u8>> {
    ids.iter()
        .map(|&id| tok.vocab()[id as usize].clone())
        .collect()
}

fn cross_boundary_tokens(tok: &BpeTokenizer) -> Vec<String> {
    tok.vocab()[256..]
        .iter()
        .filter(|token| crosses_word_boundary(token))
        .map(|token| String::from_utf8_lossy(token).into_owned())
        .collect()
}

/// 打印成 Python `bytes` 的样子（`b'hug'`），方便和 D2L 的输出对照。
fn py_bytes(bytes: &[u8]) -> String {
    let mut out = String::from("b'");
    for &b in bytes {
        match b {
            b'\\' => out.push_str("\\\\"),
            b'\'' => out.push_str("\\'"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(b as char),
            _ => out.push_str(&format!("\\x{b:02x}")),
        }
    }
    out.push('\'');
    out
}

fn py_bytes_list(tokens: &[Vec<u8>]) -> String {
    let items: Vec<String> = tokens.iter().map(|token| py_bytes(token)).collect();
    format!("[{}]", items.join(", "))
}

/// D2L 18.6.2：按书中代码单元的顺序复现字符级 BPE 的输出。
fn demo_subword_embedding() {
    // D2L: raw_token_freqs = {'fast_': 4, 'faster_': 3, 'tall_': 5, 'taller_': 4}
    let raw_token_freqs = [("fast_", 4), ("faster_", 3), ("tall_", 5), ("taller_", 4)];
    let mut tokenizer = bpe::BpeTokenizer::new();

    let token_freqs = init_token_freqs(&raw_token_freqs);
    println!("{}", show_token_freqs(&token_freqs));

    // D2L: num_merges = 10，每轮打印选出的符号对
    let token_freqs = tokenizer.train(token_freqs, 10);
    for (i, (left, right)) in tokenizer.merges().iter().enumerate() {
        println!("merge #{}: ('{left}', '{right}')", i + 1);
    }

    // D2L: pprint(symbols, compact=True)
    println!("{:?}", tokenizer.symbols());

    // D2L: print(list(token_freqs.keys()))
    let keys: Vec<String> = token_freqs
        .iter()
        .map(|(symbols, _)| symbols.join(" "))
        .collect();
    println!("{keys:?}");

    // D2L: tokens = ['tallest_', 'fatter_']; print(segment_BPE(tokens, symbols))
    println!("{:?}", tokenizer.segment(&["tallest_", "fatter_"]));
}

/// 打印成 Python dict 的样子，方便和 D2L 的输出对照。
fn show_token_freqs(token_freqs: &TokenFreqs) -> String {
    let items: Vec<String> = token_freqs
        .iter()
        .map(|(symbols, freq)| format!("{:?}: {freq}", symbols.join(" ")))
        .collect();
    format!("{{{}}}", items.join(", "))
}
