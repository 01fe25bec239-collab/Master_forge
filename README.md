# Master Forge

Master Forge is designed to help you build, train and compare neural networks on your own computer.

**Status** — The design is finished. Code comes next. There’s nothing to install yet.

## What it does

Can a language model use information from further back in a text? Import the model, replace the part that remembers earlier words and check the connections. Train both versions on the same examples with equal computing budgets, then compare accuracy and running cost.

## How a model is represented

This graph shows a small language model converting each word piece to a number, then to a list of 512 values called a vector. Attention combines information from earlier pieces. One adapter reduces its output to the 256 values the new memory expects, and another restores the width to 512.

<picture>
  <source media="(max-width: 760px) and (prefers-color-scheme: dark)" srcset="assets/readme/model-narrow-dark.svg">
  <source media="(max-width: 760px)" srcset="assets/readme/model-narrow.svg">
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/model-dark.svg">
  <img src="assets/readme/model.svg" alt="Block 2 sends 512 values to memory. Two adapters narrow the input to 256 and widen the output to 512. Both versions are kept." width="100%">
</picture>

Each model description gets a fingerprint, a code that changes when you replace a part but stays the same when you rename it.

## How an idea becomes a tested model

You decide which repairs to accept and set a search budget. Master Forge checks each variant before training. The experience store keeps past costs and results to suggest which variants to try first.

<picture>
  <source media="(max-width: 760px) and (prefers-color-scheme: dark)" srcset="assets/readme/search-narrow-dark.svg">
  <source media="(max-width: 760px)" srcset="assets/readme/search-narrow.svg">
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/search-dark.svg">
  <img src="assets/readme/search.svg" alt="Check, repair, search, train, compare and publish. Refusals include a reason. Revise the design if there’s no gain. Past results advise the next search." width="100%">
</picture>

Choose an engine (the program that runs the model) and approve a release that runs without Master Forge.

## How results are judged

To check a faster engine, first specify which outputs must match and how much they may differ. An invalid reference run leaves the comparison unknown. If any required check fails, the engine fails the comparison.

<picture>
  <source media="(max-width: 760px) and (prefers-color-scheme: dark)" srcset="assets/readme/judgement-narrow-dark.svg">
  <source media="(max-width: 760px)" srcset="assets/readme/judgement-narrow.svg">
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/judgement-dark.svg">
  <img src="assets/readme/judgement.svg" alt="An engine passes only if every required check passes. A separate evaluator counts each use of hidden questions and releases only a summary." width="100%">
</picture>

A separate evaluator compares models on hidden questions and releases only a summary, so the trainer never sees the test data.

## How the program is built

The desktop app, command line and any AI app you connect send requests to the same control service. It checks permissions and controls the project record. Workers run jobs in isolation and can submit only draft results.

<picture>
  <source media="(max-width: 760px) and (prefers-color-scheme: dark)" srcset="assets/readme/system-narrow-dark.svg">
  <source media="(max-width: 760px)" srcset="assets/readme/system-narrow.svg">
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/system-dark.svg">
  <img src="assets/readme/system.svg" alt="The control service authorises jobs and checks worker drafts before storage. Other computers need permission. Refusals are recorded." width="100%">
</picture>

A separate checker verifies proofs, and only the evaluator can read sealed test questions.

## Principles

- **Unknown never counts as a pass.** A missing check stays visible.
- **Estimates can change the search order.** Only a proof can rule out a design early.
- **AI assistance is optional.** You can connect your own AI. Master Forge never starts one on its own.
- **You decide which version to use.** Every version stays available with its results.

## Status and planned languages

Implementation comes next. The planned languages for describing models are Python, Rust, C and C++.

## Licence

Choose [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE) (`MIT OR Apache-2.0`).
