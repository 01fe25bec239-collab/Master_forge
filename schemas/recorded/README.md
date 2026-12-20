# Recorded answers

One frame in each file: the length as u32 little-endian, then the record. They
stand in for a part that is not joined yet. A test in `crates/mf-wire` keeps
every byte. All facts belong to attempt 41, epoch 3.

| File | Says | Does not say |
|---|---|---|
| `tree-gone.bin` | every process of the attempt is confirmed gone | that a device is quiet or the bill is final |
| `tree-not-confirmed.bin` | at least one process could not be confirmed gone | that it still runs. Everything stays on hold |
| `device-quiet.bin` | the device and its transfers are confirmed quiet | that the bill is final |
| `bill-final.bin` | the final usage: 2 s of wall time, 2 of money | that the tree is gone |
| `capture-ready.bin` | a complete capture is stored under this object ID | that its content is right |
| `permission-denied.bin` | the caller has no valid permission | which object exists |
| `old-generation.bin` | the request names an older revision than the current one | what the current one holds |
