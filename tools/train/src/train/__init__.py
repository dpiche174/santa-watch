#!/usr/bin/env python3
"""Trains the small santa / not_santa CNN (same idea as github.com/salekd/santa) and exports ONNX.

Optional: the camera works without a model (color heuristic). Needs: pip install torch onnx onnxscript pillow

Dataset layout:
    data/santa/*.jpg
    data/not_santa/*.jpg

Usage: python train.py data model.onnx
Then:  santa-camera run --model model.onnx --model-size 28
"""

import sys
from pathlib import Path

import torch
import torch.nn as nn
from PIL import Image
from torch.utils.data import DataLoader, Dataset

SIZE = 28


class Images(Dataset):
    def __init__(self, root: Path):
        self.items = [(p, 1) for p in (root / "santa").glob("*")] + [
            (p, 0) for p in (root / "not_santa").glob("*")
        ]

    def __len__(self):
        return len(self.items)

    def __getitem__(self, i):
        path, label = self.items[i]
        img = Image.open(path).convert("RGB").resize((SIZE, SIZE))
        x = torch.tensor(list(img.getdata()), dtype=torch.float32).view(SIZE, SIZE, 3)
        return x.permute(2, 0, 1) / 255.0, label


def lenet() -> nn.Module:
    return nn.Sequential(
        nn.Conv2d(3, 20, 5, padding=2),
        nn.ReLU(),
        nn.MaxPool2d(2),
        nn.Conv2d(20, 50, 5, padding=2),
        nn.ReLU(),
        nn.MaxPool2d(2),
        nn.Flatten(),
        nn.Linear(50 * 7 * 7, 500),
        nn.ReLU(),
        nn.Linear(500, 2),
        nn.Softmax(dim=1),
    )


def main():
    data, out = sys.argv[1], sys.argv[2]
    epochs: int = 25

    loader = DataLoader(Images(Path(data)), batch_size=32, shuffle=True)
    model = lenet()
    opt = torch.optim.Adam(model.parameters(), 1e-3)
    weight = torch.tensor([1.0, 3.0])  # santa is the rare class
    for epoch in range(epochs):
        total = 0.0
        for x, y in loader:
            opt.zero_grad()
            loss = nn.functional.nll_loss(torch.log(model(x) + 1e-8), y, weight=weight)
            loss.backward()
            opt.step()
            total += loss.item()
        print(f"epoch {epoch + 1}: loss {total / len(loader):.4f}")
    model.eval()
    torch.onnx.export(
        model,
        torch.zeros(1, 3, SIZE, SIZE),
        out,
        input_names=["input"],
        output_names=["probs"],
    )
    print("wrote", out)


if __name__ == "__main__":
    main()
