import csv
import gzip
from pathlib import Path

import torch
import torch.nn as nn
from torch.nn.utils.rnn import pack_padded_sequence
from torch.nn.utils.rnn import pad_sequence
from torch.utils.data import DataLoader, Dataset

PAD_IDX = 0
VOCAB_SIZE = 128  # ASCII 0~127，其中 0 保留给 PAD

# 内置小型演示数据（零外部文件可直接跑通；完整训练可替换为 names_train.csv.gz）
DEMO_SAMPLES: list[tuple[str, str]] = [
    ("Maclean", "English"),
    ("Smith", "English"),
    ("Johnson", "English"),
    ("Williams", "English"),
    ("Taylor", "English"),
    ("Davies", "English"),
    ("Vajnichy", "Russian"),
    ("Ivanov", "Russian"),
    ("Petrov", "Russian"),
    ("Sokolov", "Russian"),
    ("Smirnov", "Russian"),
    ("Volkov", "Russian"),
    ("Li", "Chinese"),
    ("Wang", "Chinese"),
    ("Zhang", "Chinese"),
    ("Chen", "Chinese"),
    ("Liu", "Chinese"),
    ("Zhao", "Chinese"),
    ("Takahashi", "Japanese"),
    ("Watanabe", "Japanese"),
    ("Kobayashi", "Japanese"),
    ("Nakamura", "Japanese"),
    ("Yamamoto", "Japanese"),
    ("Sato", "Japanese"),
]


def name_to_tensor(name: str) -> torch.Tensor:
    """将姓名字符串编码为一维 ASCII 索引张量（避开 PAD_IDX=0）。"""
    codes = [min(max(ord(ch), 1), VOCAB_SIZE - 1) for ch in name.strip()]
    return torch.tensor(codes, dtype=torch.long)


# 1. 自定义 Dataset：支持内存样例与 .csv.gz 文件两种加载方式
class NameDataset(Dataset):
    def __init__(
        self,
        samples: list[tuple[str, str]],
        country2idx: dict[str, int] | None = None,
    ) -> None:
        self.samples = samples
        if country2idx is None:
            countries = sorted({country for _, country in samples})
            self.country2idx = {c: i for i, c in enumerate(countries)}
        else:
            self.country2idx = country2idx
        self.idx2country = {i: c for c, i in self.country2idx.items()}

    @classmethod
    def from_csv_gz(
        cls,
        path: str | Path,
        country2idx: dict[str, int] | None = None,
    ) -> "NameDataset":
        """读取标准 names_train.csv.gz / names_test.csv.gz（每行格式：name,country）。"""
        samples: list[tuple[str, str]] = []
        with gzip.open(path, mode="rt", encoding="utf-8") as f:
            reader = csv.reader(f)
            for row in reader:
                if len(row) >= 2 and row[0].strip():
                    samples.append((row[0].strip(), row[1].strip()))
        return cls(samples, country2idx=country2idx)

    def __len__(self) -> int:
        return len(self.samples)

    def __getitem__(self, idx: int) -> tuple[torch.Tensor, int]:
        name, country = self.samples[idx]
        return name_to_tensor(name), self.country2idx[country]


# 2. 自定义 collate_fn：按当前 batch 最大长度做 Padding，并记录真实长度
def collate_names(
    batch: list[tuple[torch.Tensor, int]],
) -> tuple[torch.Tensor, torch.Tensor, torch.Tensor]:
    seqs, labels = zip(*batch)
    lengths = torch.tensor([len(s) for s in seqs], dtype=torch.long)
    padded_seqs = pad_sequence(seqs, batch_first=True, padding_value=PAD_IDX)  # (B, L_max)
    labels_tensor = torch.tensor(labels, dtype=torch.long)                   # (B,)
    return padded_seqs, lengths, labels_tensor


# 3. 模型设计：Embedding -> Bidirectional GRU -> Linear
class NameClassifier(nn.Module):
    def __init__(
        self,
        vocab_size: int,
        embedding_dim: int,
        hidden_size: int,
        num_classes: int,
        num_layers: int = 2,
        bidirectional: bool = True,
    ) -> None:
        super().__init__()
        self.bidirectional = bidirectional
        self.num_directions = 2 if bidirectional else 1

        self.embedding = nn.Embedding(
            num_embeddings=vocab_size,
            embedding_dim=embedding_dim,
            padding_idx=PAD_IDX,
        )
        self.gru = nn.GRU(
            input_size=embedding_dim,  # 与 embedding_dim 严格对齐
            hidden_size=hidden_size,
            num_layers=num_layers,
            batch_first=True,
            bidirectional=bidirectional,
        )
        # 双向时拼接前向与反向最终隐状态，特征维为 hidden_size * 2；输出 raw logits 不做激活
        self.fc = nn.Linear(hidden_size * self.num_directions, num_classes)

    def forward(self, padded_seqs: torch.Tensor, lengths: torch.Tensor) -> torch.Tensor:
        # padded_seqs: (B, L_max) -> embedded: (B, L_max, E)
        embedded = self.embedding(padded_seqs)

        # 压缩掉 PAD 位置；lengths 必须在 CPU 上，enforce_sorted=False 自动排序与还原
        packed = pack_padded_sequence(
            embedded,
            lengths.cpu(),
            batch_first=True,
            enforce_sorted=False,
        )

        # hidden 形状固定为 (num_layers * num_directions, B, H)
        _, hidden = self.gru(packed)

        if self.bidirectional:
            # 取最后一层的前向终态 hidden[-2] 与反向终态 hidden[-1] 沿特征维拼接 -> (B, 2H)
            feat = torch.cat([hidden[-2], hidden[-1]], dim=1)
        else:
            feat = hidden[-1]  # (B, H)

        return self.fc(feat)   # (B, num_classes) raw logits


def main() -> None:
    torch.manual_seed(42)
    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")

    # 替换为真实数据集时：train_ds = NameDataset.from_csv_gz("./data/names_train.csv.gz")
    dataset = NameDataset(DEMO_SAMPLES)
    loader = DataLoader(
        dataset,
        batch_size=8,
        shuffle=True,
        collate_fn=collate_names,
    )

    model = NameClassifier(
        vocab_size=VOCAB_SIZE,
        embedding_dim=64,
        hidden_size=64,
        num_classes=len(dataset.country2idx),
        num_layers=2,
        bidirectional=True,
    ).to(device)

    criterion = nn.CrossEntropyLoss()
    optimizer = torch.optim.Adam(model.parameters(), lr=1e-3)

    epochs = 40
    for epoch in range(1, epochs + 1):
        model.train()
        running_loss = 0.0
        total_samples = 0

        for padded_seqs, lengths, labels in loader:
            padded_seqs = padded_seqs.to(device)
            labels = labels.to(device)

            logits = model(padded_seqs, lengths)
            loss = criterion(logits, labels)

            optimizer.zero_grad(set_to_none=True)
            loss.backward()
            torch.nn.utils.clip_grad_norm_(model.parameters(), max_norm=1.0)
            optimizer.step()

            batch_size = labels.size(0)
            running_loss += loss.item() * batch_size
            total_samples += batch_size

        if epoch % 10 == 0 or epoch == 1:
            print(f"epoch={epoch:2d} | loss={running_loss / total_samples:.4f}")

    # 推理验证：对单条姓名做预测并打印 Softmax 置信度
    model.eval()
    with torch.no_grad():
        for test_name in ["Maclean", "Vajnichy", "Chen", "Takahashi"]:
            seq = name_to_tensor(test_name).unsqueeze(0).to(device)  # (1, L)
            length = torch.tensor([seq.size(1)], dtype=torch.long)
            logits = model(seq, length)
            probs = torch.softmax(logits, dim=1).squeeze(0)
            pred_idx = int(probs.argmax().item())
            print(
                f"{test_name:10s} -> {dataset.idx2country[pred_idx]:8s} "
                f"(p={probs[pred_idx].item():.4f})"
            )


if __name__ == "__main__":
    main()
