# Master Forge

Master Forge is an app designed to help you create new kinds of AI models on your own computer.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/puffin-dark.svg">
  <img src="assets/readme/puffin.svg" alt="A puffin holds a glowing memory block too narrow for the slot in an open green computer.">
</picture>

Imagine a model writing a mystery. By the last page, it’s forgotten who stole the fish.

**What if you swapped out its memory**, the part that keeps track of earlier words?

Try your design in an existing model. If the parts don’t fit, Master Forge could suggest an adapter. You decide.

Set a budget to search for better designs.

## How it works

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/journey-dark.svg">
  <img src="assets/readme/journey.svg" alt="Swap a part, check and repair the fit, search designs, train and test separately, compare fairly, then try another idea or share a copy.">
</picture>

Does the new memory help? Train both versions on the same examples with equal computing work. Then give them the same surprise quiz, kept secret during training.

If one scores higher but the other costs less, you see both. Others can run your shared model without Master Forge.

## What makes it different

- **You can rewind.** Each version keeps its results, even failed attempts.
- **“Unknown” is an answer.** An unfinished check never counts as a pass.
- **A guess can reorder the search.** Only proof can rule a design out early.
- **It works without AI.** Connect your own assistant if you like. Master Forge never starts one itself.

## Where things stand

The design is finished. The code comes next. There’s nothing to install yet.

We plan to support Python, Rust, C and C++ for describing models in the first release.

## Licence

Your choice of [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE) (`MIT OR Apache-2.0`).
