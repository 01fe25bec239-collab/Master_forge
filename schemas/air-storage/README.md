# Stored records, packing 04

This is how a region of `schemas/air-se3` is kept on disk. It says nothing about meaning. The identity of a design is its region digest there. `v1.toml` holds the fields, numbers and names. This file holds the rules. One region with one choice of shared evaluations has exactly one set of objects.

The storage digest is BLAKE3-256 in derive-key mode with the context `w1 air-storage/1 schema`, over the list of the exact bytes of `v1.toml` and `README.md`, in the list form of `schemas/air-se3` section 2.2. `examples-v1.txt` begins with it. It is made by a script and is not covered.

## 1 Numbers

`n` is an unsigned number of at most 64 bits in groups of seven bits, the lowest group first. Each byte but the last has its high bit set. It has the shortest form and at most ten bytes, and the tenth byte is 1. A longer form, an eleventh byte and a value above 2^64 - 1 are refused with `Malformed`, reason `number`. `t` is `n` for a length and then that many bytes. `id` and `digest` are 32 bytes. `many X` is `n` for a count and then the entries one after the other, without lengths of their own. Indices and positions begin with 0.

These forms are only for the storage fields. Whatever stands in `t(X)` has the bytes of `schemas/air-se3` with its u64 counts.

## 2 Object IDs

An object has a type name and bytes. Its ID is plain BLAKE3-256 over: the length of the tag as u64 little-endian, the tag, the number of bytes as u64 little-endian, the bytes. The tag is `mf-object/1 ` with its last space, then the type name. The bytes are hashed uncompressed. An ID is never used as a digest of the language and no such digest is used as an ID.

## 3 Profile object and boundary

The profile object is a `blob` whose bytes are the tuple `storage_profile` alone: core text, profile text, schema digest. It has no envelope. Every region record and every auxiliary value names it. It must be there, because it says which definitions the record means. Another ID in this place is `Unsupported`, reason `header`, found when the ID is read. The right ID without the object is `Missing`, reason `object`, found when the object is opened. Storage has its own version. A new packing changes IDs and no region digest.

The boundary is the tuple `region_boundary`: scope, states, starts, resets, interface, and all yield ports in order, the strict one too. The parameters stand beside it. Lengths are the numbers of the region, never the lengths of a run.

## 4 air-region

The fields stand in the order of `v1.toml`. The first seven bytes are the letters `MF-AIR` and the byte 4. `parameters` holds every parameter port, the strict one too. `row_count` and `shared_count` may be 0. A region without rows has the summary, the exits and two empty trees.

## 5 Trees and lists

A tree with no items is one byte, which is 0. Else it is the number of list levels, the ID of the top object and the number of items below it, which equals the count before it. With one leaf there are no list levels, and the top object is the leaf. With more leaves the leaves stand in `air-list` pages, these again in `air-list` pages, until one is left. An entry of a list holds the ID and the number of items below it, which is at least 1. A list with one entry is used only if the cut leaves it as the last page of a level that has other pages. More than eight levels are refused.

The place says what the leaves are: rows or gaps. A list does not say it.

## 6 air-rows

A page holds four lists and then its rows. `operations`: component of the meaning. `results`: the bytes of a port. `children`: the ID of the child list. `operands`: the ID of the operand list. Each list holds each value once, in the order in which the rows of this page use it first, inside a row from the first result to the last. No other value stands there.

A row is six fields. The first number is twice the place in `operations`, plus the strict bit. The results list names one place for each result, the strict result too. The instance is written beside the attributes and must be the same, also for 0. A row without children names the empty child list.

## 7 Links and shared rows

A link names the source of an operand or a yield. Its number is 8 x value + 2 x kind, plus 1 if the port is not 0. Then the port follows.

- Kind 0: the value is the number of the parameter.
- Kind 1: the value is the distance back, at least 1. A row counts from itself. A yield counts from the place after the last row, so 1 is the last row.
- Kind 2: the value is the place in the shared list.

The number of links in `exits`, with the one that section 12 leaves out, is the number of yield ports in the boundary, else `NotCanonical`, reason `link`.

A row is shared if at least 8 operand references in the operand lists of the rows go to it. All its ports count together. A repeated reference counts each time. Yields do not count, and references that are left out by section 12 do not count. All operand references to a shared row have kind 2, all others to a row have kind 1. Yields have only kinds 0 and 1, also to a shared row. A shared row stands before the row that uses it.

A reader counts again. A wrong kind, a wrong list or a port 0 that is written out is `NotCanonical`, reason `link`.

## 8 Cuts

Cuts depend only on the content, so that a small change moves few pages.

**Rows.** For row i take these bytes: the component ID of the operation, one byte for the strict bit (0 or 1), `many t(port)` of its results, `t(attributes)`, the instance as in the row, the ID of the child list, the ID of the operand list. h(i) is their plain BLAKE3-256. Then g(i) is the plain BLAKE3-256 of h(max(0, i - 7)) to h(i), one after the other. The window begins with the first row of the region and does not begin again at a page. A page ends after row i if it then has at least 16 rows and the low six bits of the first byte of g(i) are 0, or if it has 256 rows, or if i is the last row.

**Gaps.** The same bounds and six bits, on the plain BLAKE3-256 of the bytes of that one gap.

**List pages.** 8 to 64 entries, on the low four bits of the first byte of the ID in the entry.

A reader checks every cut. Equal rows give equal hashes. So a long run of equal rows is cut only every 256 rows.

## 9 air-gaps

The shared rows in rising order, each as the distance from the one before. The first one counts from -1, so row 0 is written as 1. The page has no count of its own: it is read number by number to its last byte. How many there are is compared with the entry of the tree in step 2 of section 15.

## 10 air-meaning

`record` is the exact input of the meaning hash. `form` is the number of the form (0 to 3). It must be the one that the record has. An opaque operation has no form here and cannot be stored in version 1. `dependencies` holds the entries of the field of the same name in the record, in the same order. Each names its kind and the component of that object. The component must have the same kind, and what it names must have the digest that the record gives: the M of an `air-meaning`, the region digest rebuilt from an `air-region`, or the plain BLAKE3-256 of the bytes of a `blob` with code.

## 11 Auxiliary values

An auxiliary value is an object of the type `blob`. Code, names, locks and the profile object are blobs too, but without this envelope. The place says which one is asked for. The bytes of an auxiliary value are: `t` of the text `mf-air-aux/03`, the ID of the profile object, the kind, `t` of the payload. The payloads stand in `v1.toml`.

- Kinds 0, 1, 2, 3 and 6 belong to a region record. Kind 0 names a meaning, a region or code. The child list and the operand list of a row are kinds 1 and 2. An empty list is a real object. An operand entry is a link and the port of the source. Kind 3 has the same form for the yields that are not left out.
- Kinds 4 and 5 belonged to lists of uses. They are refused.
- Kind 6, the summary: the channels of the yields with a token type in order, the strict one too, one byte whether a row of the region can stop (`can_stop` of section 9.1 there, not the strict token), one byte whether a row or a child of it is not deterministic.
- Kinds 7 and 8 belong to learning. Their places are fixed here. They may not be written before the learning format has a schema. Their numbers of local definitions are those of the learning walk, never row numbers.

One value has one object. One region digest may have two objects, for example two children of one `switch`, of which one uses a row twice and the other holds two equal rows. The uses of a row (who reads it) are not stored. A reader builds them after loading, checks them against the links in both directions, and throws a wrong one away.

## 12 Order of rows and the strict token

The rows stand in the canonical order of `schemas/air-se3` section 10.1.

If the region has the strict token, it is one chain. Then the strict bit is 1 on exactly the rows of the chain. Their operand lists leave out the last operand, and `exits` leaves out the last yield. The reader puts them back: the first marked row takes the last parameter, each next one the last result of the marked row before, and the last yield is the last result of the last marked row, or the parameter if no row is marked. All ports of the token stay in `parameters`, `results` and the boundary. Named channels are never left out.

If it does not have the token, all bits are 0 and nothing is left out. If a region has it and it is not one chain, it is refused. So no region has two spellings. A link that could be left out and is written, or a bit without a place in the chain, is `NotCanonical`, reason `strict`.

## 13 What each use needs

`[closure]` lists the objects that must be there and checked before a use begins. The profile object belongs to every one of these sets. All named objects are followed to the end. A missing one stops the use. A proof gets the sorted list of (kind, ID) with the bytes, not a path. An exchange is written anew from the record. The table never holds more than the use needs, so an unused object is no error in the store but is one in a proof list.

## 14 Manifest

A revision of a design is an object of the type `manifest`. Its first seven bytes are the letters `MF-REV` and the byte 1. So it cannot be taken for a manifest of the parts of a file.

- `parents`: the manifests it was made from, none for the first one, no one twice. The first is the one that was edited. For a merge the others follow in the order that the author gave.
- `generation`: 0 without a parent, else one more than the largest generation of a parent.
- `record`: the `air-region`. `root`: its region digest. `profile`: the profile object. The three must agree: the profile is the one in the head of the record, else `Unsupported`, reason `header`, and the root is the one that a reader rebuilds, else `DigestMismatch`, reason `root`.
- `lock`: a `blob` with the registry lock of the program that wrote it. It says where a record comes from. It is not needed to read it.
- `source`: a `blob` with the source text or import, if there is one.
- `attachments`: pairs of kind and object, sorted by kind, then by ID, no pair twice. Exactly one of them has the kind provenance.

A lasting name of a row is the ID of the `air-region`, the row number and the port. A page and a place in it are never such a name, and a D alone is not either, because two rows may have it. One region digest may have many records and revisions. All of them are kept.

## 15 Reading

A reader checks the bytes left before it uses a count, works without recursion, and reads every object to its last byte. It checks the ID of each object, the kind that the place asks for, the cuts, the lists, the links, the strict spelling and the summary. Then it rebuilds every tuple of `schemas/air-se3` and compares the root. The rebuilt region passes all checks of section 13.1 there. Only then may it be used.

The first mistake answers, in this order.

1. **Objects.** For an object: that it is there, its ID, its header or envelope, its kind, its bytes from first to last. A value of `schemas/air-se3` in it, also a port beside a link and a channel of the summary, is read at its place, with the refusals of phase 2 there. The payload of an auxiliary value is read at its place, before bytes that are left over after it. `instance` is checked at its row, after the last field of the row. `dictionary` is checked after the last byte of its page. The form of an `air-meaning`, then the number and the kinds of its dependencies, are checked after the last byte of that object. So bytes that are left over answer before a wrong `dictionary`, form or dependency. An object is read whole before the first object that it names. These are then opened in the order in which its fields name them, depth first, each one once. So the profile object comes first, the parameters come before the rows, and a list of a page before the next list. `Cyclic` answers when the walk comes to an object that it has not finished. A missing object that the walk would reach later does not answer then. Of a manifest only the profile object and the record are opened here, in this order. Its other objects are opened by the use that needs them (section 13).
2. **Records.** Only after all objects of the whole record, with all children and bodies. For each region from the leaves up, in the order in which the walk finished them, each step over the whole region before the next one:
   - the strict spelling: bits, last results, links to a token that is left out,
   - the links, with the shared list as the pages of gaps really hold it: every source and port, that exactly the rows with enough references are shared, and that there are as many exits as yields,
   - the order of the rows,
   - the cuts: every page of rows, of gaps and of a list ends where section 8 says. What counts is the number of items that a page really has, not the number beside its ID,
   - the trees: the one byte of an empty tree is 0. The number in an entry is at least 1 and is the number of items below it, also the row count that a page of rows gives itself. The total is the sum and the count in the head. No list level stands above a single page. All these are `NotCanonical`, reason `tree`.

   Then the checks of section 13.1 there, phases 4 to 6. Then the summary. A digest that a dependency names is compared when that object is rebuilt, so before the regions that use the definition.
3. **Root.** The root that was asked for or that a manifest names. The profile ID of a manifest is checked at its place, its other rules at the end of its bytes.

Reasons stand in `[[refusal]]`.

## 16 Side tables

Names and layout, provenance, display roles, references to evidence, and learning are attachments of a manifest. They are separate objects. Changing one gives a new manifest with the same region digest.

An attachment is asked for with a revision, an address and a kind. The address is the region digest, or a node digest with its region, and for one occurrence the path of regions, the row number and the port. There are five answers: the value, `absent` (never there), `detached` (was there, its place was edited away), `unsupported` (this reader does not know the kind) and `refused` (no right). They are different answers. None of them is an empty value. If two places fit the address, the answer is `refused` and names both.

## 17 Versions and the one exception

A store keeps pages of 16 to 256 rows, not single nodes. A small edit writes the changed page again, with rows that did not change. This is the only exception from the rule that an edit stores only what is new. It stands under one condition: a later comparison of whole stores on real designs. If that fails, no more records of this packing are written. The written ones stay readable by this reader. Another way of storing gets another header.

air-se/2 records keep their own store format and reader. The header decides, never a trial.

## 18 The worked record

`examples-v1.txt` holds all objects of the worked record of `schemas/air-se3`, emit first and emit last, and page ends for longer regions.

## 19 packed_layout@1

This record stands beside a stored weight whose numbers are packed in bytes. It says how to get the logical numbers back. It is a layout and no meaning: two packings of the same numbers belong to the same design. The stored bytes still have their own digest.

Fields: `port` is the name of the weight in its file. `type` is the logical type of a number. `range` is the smallest and the largest value that may stand there, for whole-number types. Each of them is one sign byte (0, or 1 below zero) and `t` of the size, little-endian without a zero byte at the end, so 0 is `00 00`. For a float type it is absent. `shape` is the logical shape. `stored` is the plain BLAKE3-256 of the packed bytes. `logical` is that of the logical numbers, each with the bits of its logical type, in row-major order.

- **plain.** The words of the type `word`, little-endian, in row-major order without gaps. A Boolean is one byte 0 or 1. The type is the logical one, or for whole numbers one that holds the whole range.
- **digits.** `base` B is at least 2, `count` m at least 1, and B^m is at most 2 to the number of bits of the word. Number i of a run lies in word i quot m, at place r = i mod m, or m - 1 - r if `first` is 1. Its digit is (word quot B^place) mod B.
- **bits.** One stream of numbers of w bits, w from 1 to 32. Bit 0 is the lowest bit of the first byte. Number i is the sum of bit(i x w + k) x 2^k for k from 0 to w - 1.
- **start.** `tensor`: one run over the whole tensor. `row`: each row of the last axis begins with a new word or byte. A tensor with the shape `[]` is one run.
- **sign.** `twos`: a digit d stands for d - (d quot 2^(w-1)) x 2^w. Only for `bits`, or if B is 2^w with w at most 32. Else `none`. `plain` always has `none`, its type holds the sign.
- The order is always row-major. Another order is another layout with its own name.

Refused at load, checked in this order, all as `LayoutRefused`: a field that breaks one of these rules (`record`), a wrong number of bytes (`size`), another digest of the stored bytes (`digest`), a word of B^m or more (`word`), places after the last number of a run that are not zero (`filling`), a value outside the range (`range`), another digest of the logical numbers (`digest`).

The packed bytes are kept in a weight file as a tensor of u8, with this record beside it.

| Numbers | Record |
|---|---|
| int4 | digits, base 16, count 2, u8, first low, sign `twos` or `none` |
| three values | digits, base 3, count 5, u8 |
| one bit | digits, base 2, count 8, u8 |
| indices of 8 bits | plain u8 |
| indices of 10 or 12 bits | bits, width 10 or 12 |
| indices below K, K no power of two | digits, base K, the largest count that fits u64 |
