# air-se/3

This is the identity format of the model language. It says which bytes a design has, so that two people who never speak write the same ones. `v1.toml` holds every tag, order, width, limit and name. This file holds the rules. If you can write two different byte strings for one design and both follow this text, the text has a mistake.

## 1 What this is

### 1.1 Files and what the schema digest covers

| File | Holds | In the schema digest |
|---|---|---|
| `v1.toml` | types, tags, limits, hashes, faults, refusals, primitives | yes |
| `README.md` | the rules | yes |
| `definitions-v1.txt` | the first registered definitions that are no primitives | no, each one binds itself by its digest |
| `examples-v1.txt` | worked examples with bytes and digests, made by a script | no |

The schema digest is BLAKE3-256 in derive-key mode with the context `w1 air-se/3 schema`. The input is the list (section 2.2) of two fields: the exact bytes of `v1.toml`, then the exact bytes of `README.md`. `examples-v1.txt` begins with the digest. One changed byte in either file is another schema and another profile. This holds for a field that nobody uses too.

Where an example and this text differ, the text is right and the example is a mistake. For one thing the examples decide: the M of each definition of version 1 is the one in the `meaning` lines of `examples-v1.txt`. Another M under such a name is a mistake of the definition file or of the reader. A new definition adds a line and changes no other one.

### 1.2 Names and state

- Profile: the text `air-se/3`. Core: the text `air-core/3`. Schema: the 32 bytes of the schema digest.
- `writes = "off"`. Until the format is switched on, records of this format exist only as private test data. A record with an unknown profile or schema may be looked at within the limits. It is never run, never reused and never a proof subject.
- air-se/2 keeps its bytes, its reader and its digests. Neither format reads the other.

### 1.3 What is not in the identity

Display names, names of lengths and rows, layout of an editor, comments, where a design came from, contracts, evidence, assumed or found value ranges, the direction in which a model writes, weights and first states of a run, storage pages, cuts, storage IDs, strict bits and shared lists. A learning rule has its own digest (section 14). None of these may change a digest of this format.

A storage ID, a view digest and a digest of this format are three kinds. One never stands in the place of another. An equal view or an equal storage ID proves nothing about equal meaning.

## 2 Bytes

Every value has exactly one spelling. A reader refuses every other one.

### 2.1 Tuple

A `tuple` is the number of its fields as u64, then for each field in the order of `v1.toml` its length in bytes as u64 and its bytes. All fields are written. No field is ever left out.

### 2.2 List

A list is written like a tuple: count, then length and bytes of each entry. The order counts. An empty list is the count 0 and nothing else. Whether a list may be empty is said where it is used. The second word in `list(type, limit)` names its largest count in `[limit]`.

### 2.3 Sum and enum

A sum is the tag as u32, then the tuple of the fields of that case. An enum is a sum whose cases have no fields: tag, then the count 0. So each enum value has 12 bytes. Tags are the numbers in `v1.toml`. An unknown tag is refused.

### 2.4 Option

An option is a sum with two cases. Absent is the tag 0 and an empty tuple. Present is the tag 1 and a tuple of one field.

### 2.5 Numbers

`u8`, `u32`, `u64` and `i64` have 1, 4, 8 and 8 bytes, little-endian, `i64` in two's complement. Counts, lengths, positions and indices are u64. There is no shorter or longer form. A Boolean is one byte, 0 or 1. A digest is its 32 bytes in order. No width of the machine, no pointer, no order of a host table and no arena number enters a value.

### 2.6 Bits of elements

The bits of one element are its exact bits, little-endian, in the size of its type: 8 bytes for f64, i64, u64, 4 for f32, i32, u32, 2 for bf16, f16, i16, u16, 1 for i8, u8, bool. A Boolean is 0 or 1. +0 and -0 differ. The bits of a NaN are kept as they are, so two NaN with other bits are two values.

### 2.7 Text

Text is valid UTF-8, byte for byte as given. Nothing is normalised. Its limit counts bytes. An empty text is refused (`Malformed`, reason `text`), except in the field `text` of `numeric_rules`.

### 2.8 Whole numbers of any size

Where a whole number has no fixed width, it is a tuple of two fields: one sign byte (0 for zero and above, 1 for below zero) and the size, little-endian, without a zero byte at the end. Zero has the sign 0 and an empty size. No type of version 1 uses this form. It stands here for extensions and for records beside this format.

### 2.9 Sets and tables

A set is written like a list. Its entries stand in the order of their bytes, compared byte by byte as unsigned numbers, a shorter one first if it is the beginning of the longer one. The bytes compared are those of the entry without its length. A table is ordered in the same way by its key. An entry or a key that stands there twice is refused.

### 2.10 Defaults and absence

A value that a definition gives by default is written out at each use. An absent option is written only where absence has a meaning of its own: an optional setting that is not given, a missing floor, unit, name, range, upper limit, instance, body promise or formal definition. An instance 0 is not an absent instance.

### 2.11 Notation of the examples

`name(a, b)` is a tuple or a case with its fields in order. `name` alone is a case without fields. `[a, b]` is a list or a set. `none` and `some(a)` are options. Digests and bytes are hexadecimal after `0x`. Text stands in double quotes, or as `0x` and its bytes if it holds a double quote.

For types the examples and `definitions-v1.txt` also use a short form. `E[N, 3]` is a tensor with element E and two axes with the role `none`. `N@time` and `N@batch` give another role. `E floor f32 unit "m"[N]` adds a floor and a unit. `E[*]` is `shaped`. `key` is the type of section 4.9. `token strict` and `token "log"` are tokens. A capital letter in brackets is a length. One capital letter as an element is an element variable. All ports of the short form have the role `value` and no name.

A length in brackets or in a setting may also be written out as a case of `dim`: `add(N, -1)`, `scale(2, N)`, `quotient(N, 2)`. `state T` is a State of T, and `tuple(T, U)` a tuple inside it.

A line `row (parameters) rows` of the examples is a region. Its parameters have the role `input` in place of `value`. Its yields are the results of its last row, in order, and nothing else. All rows before the last one are submitted too. A region with more than that prints its header: the parameters, then the word `yields` and the yields. Text after `where` gives ranges as in `N in 1..8`, constraints as in `within(add(N, 1), 1..8)` or `conditioned(D, 6, [equal(N, 2)])`, and with the word `entry` before it an entry predicate.

## 3 Digests

### 3.1 The function

H_tag(tuple) is BLAKE3-256 in derive-key mode. The context is `w1 air-se/3 ` with its last space, then the tag: `meaning`, `parameter`, `node` or `region`. The input is the bytes of the tuple. Its first field is always the schema digest.

### 3.2 M, the meaning of an operation

M = H_meaning(`meaning`). The 16 fields after the schema digest are, in order: dialect, name, version, signature, defaults, type rule, information flow, effects and control, NaN observation, numerics, commuting operands, numeric and fault rules, meaning (`semantics`), body promise, formal definition, dependencies. Section 6 explains them. Derivatives, lowerings, costs, evidence and other implementations are not in M.

### 3.3 P, a parameter

P = H_parameter(schema, position, port). The position counts from 0 in the region that has the parameter. Two parameters at one position with one port have one P, also in two regions. The region that uses P gives it its scope.

### 3.4 D, a node

D = H_node(schema, M, results, attributes, children, inputs).

- `results`: the port of each result, in port order, the strict token last (section 9.3).
- `attributes`: section 8.1. `children`: the region digests in the order of the signature.
- `inputs`: one reference for each operand, in port order, the strict token last.

Two calls with one D may be two evaluations. The region lists its yields, and the stored record lists the rows. Equal D means equal value and faults, not one run.

### 3.5 R, a region

R = H_region(schema, parameters, scope, states, starts, resets, interface, yields). Section 10.

### 3.6 References

A reference is (tag, digest, port). The tag is `parameter` or `node`. For a parameter the port is 0. For a node it is the number of the result. `meaning` and `region` are refused here with `Dangling`, reason `digest`.

## 4 Types

### 4.1 Element types

`dtype` lists 15 element types. `f8e4m3` and `f8e5m2` can be described. No operation of version 1 takes them.

### 4.2 Floor

A floor is the least float format in which a value may be held. It stands beside a concrete float element and is itself a float format, else `FloorMismatch`. The element type need not cover the floor. A lowering must.

A float value with the role `state`, `decay` or `rule_state` must have a floor. The usual one is f32. It is written out, never left to the reader. A missing one is `FloorMismatch`.

Which format covers which: f8e4m3 and f8e5m2 are covered by f16, bf16, f32, f64. f16 and bf16 by f32 and f64. f32 by f64. Each covers itself. A lowering keeps the asked format if it covers the floor, else it takes the floor if that covers the asked format, else f32.

### 4.3 Units

A unit is a text label of a tensor and part of its type. Two units are equal if their bytes are equal. There is no calculation with units. The signature of an operation says for each element variable whether a unit is allowed (section 6.3). If it is, all operands and results of one unit class have the same unit, or none has one.

So `add`, `sub`, `neg`, `where` on its two values, `reduce_sum`, `reduce_max`, `convert` and all moves of elements keep a unit. `mul`, `div`, `square`, `sqrt`, `exp`, `matmul` take no unit. A comparison and a condition with a unit is refused with `UnitMismatch` (entry `comparison_unit` of `[[refused]]`). A Boolean result has no unit.

### 4.4 Lengths of axes

A length is written with the seven cases of `dim`. `length(k)` is length number k of the scope. `literal` is a number. In `scale` the number stands first. The divisor of `quotient` and `remainder` is at least 1, else `ShapeMismatch`, reason `shape`. `quotient` rounds down, and `0 <= remainder < divisor`.

An expression is kept as the design has it. Nothing is folded, sorted or simplified: `add(N, M)` and `add(M, N)` are two lengths of which one is another spelling in the design, and they have two digests. There is one exception. An expression that holds no `length` is refused with `NotCanonical`, reason `spelling`. It must be a `literal`.

A length is **bounded** if it has a range whose upper limit holds only bounded lengths. The lower limit does not count. A limit that leads back to its own length bounds nothing. Such a range is the one in its declaration, in a signature the one of its `fresh` source, or a `within` of this length alone in `constraints` of the same scope. An `equal` of this length alone with k, in `constraints` or in `entry`, counts as the range `k..k`. So `equal(H, K)` bounds H if K is bounded, and K if H is bounded. One such range is enough. A `within` in `entry` and every premise do not count.

A `product` is an **open product** if both its sides hold a length and one length in it is not bounded. It may stand in two places. One is a whole side of a `conditioned` constraint (section 5.2), also in `entry` or in a premise. The place decides: the same product inside a longer expression of that constraint is refused. The other is a port or a setting, if `constraints` of the same scope has a `conditioned` constraint, not one in a premise, of which the same product is a whole side. In a port or a setting it may be a part of a longer expression. The products inside an open product are part of it. "The same" is decided by section 5.7: their normal forms are equal. So `product(W, H)` may stand beside `D = product(H, W)`, and the two spellings keep two digests. A side with a divisor below 1 or with a product that does not fit (section 5.8) allows nothing. In a signature its own `constraints` count. In every other place it is `ShapeMismatch`, reason `shape`.

The length of an axis is at least 0. A literal below 0 is `ShapeMismatch`. An expression with a length and a negative number is an open check of its row, with the fault `ShapeMismatch` (section 9.1). All this holds for a length in a setting too.

### 4.5 Axes and roles

An axis is a length and a role: `none`, `time` or `batch`. The tag 0 is not used and is refused. The role belongs to the place where the axis stands. Two axes with one length may have two roles. A role is part of the type and changes the digest.

A formal axis with the role `none` in the signature of a definition takes any role. Another formal role takes only itself.

### 4.6 Types

| Case | Is | Where it may stand |
|---|---|---|
| `tensor` | elements in row-major order, last axis fastest | everywhere |
| `key` | a key of a random generator | everywhere |
| `token` | the place in a chain of effects | ports |
| `state` | a State that holds a value of a type: a tensor, a key, or a tuple of such types | ports |
| `tuple` | an ordered product | only inside `state` and in ports of an opaque operation |
| `term`, `set`, `distribution` | described only | ports of an opaque operation |
| `opaque` | a named foreign type with the digest of its own schema | ports of an opaque operation |
| `shaped` | a tensor of any rank with one element variable or type | only in the signature of a definition |

A type in another place is refused with `Unsupported`, reason `operation`. A tensor, a key or a tuple never holds a token or a State.

### 4.7 Ports and roles

A port is a type, a role and an optional name. A name is only for a value that the outside sees under this name. It counts. It stands only at the parameters and yields of a program root. A name inside is refused with `PortMismatch`, reason `role`. A label is no name and is not written.

| Role | Where |
|---|---|
| `value` | everywhere |
| `input`, `parameter(slot, instance)` | parameters of a program root |
| `buffer`, `decay`, `rule_state` | everywhere |
| `state(law, delay)` | on a type `state`, at parameters, yields and results of `state_out` |
| `output`, `objective`, `metric` | yields of a program root |

`parameter(slot, instance)` is a weight. One weight used twice is one parameter used twice. Two slots or two instances are two weights, also with equal values. In a signature every role is `value`, and `value` takes every role of an operand.

The law of a State is `recurrent`, a value that each step replaces, or `append(axis)`, a value that grows along this axis. The delay is at least 1: how many steps later the value is read. A delay 0 or an axis that the value does not have is `StateMisused`.

### 4.8 Rank zero

A single number is a tensor with the shape `[]`. It has one element. There is no other form. Only a tensor with an axis of length 0 is empty.

### 4.9 Keys

A Key is `key("threefry2x32", 1)`: two u32 words. Another scheme or version is refused with `Unsupported`, reason `operation`. A Key is never a tensor, never an element and never the value of an element variable.

A Key is used at most once on each path. An operand and a yield are uses. The branches of `cond` and `switch` are separate paths, so a Key that goes into the row counts once. A Key may be a carry of `scan` or `while`. It may not be a sliced operand, a sequence or a constant of `map`, `scan` or `while`. The test of a `while` never gets it. A second use is `KeyReused`, also if a result is never read. A Key that nobody uses is allowed.

Only `rng_split` and `fold_in` make keys from keys. Two different keys are two different uses. Nothing here says that their bits are independent.

### 4.10 State

A value of type `state` goes from a parameter through `core.ctrl/state_out@1` to a yield. It may also be an operand and a result of `call`, `cond` and `switch`, and a carry of `scan` and `while`, with the same type each time. It is never a sliced operand, a sequence or a constant of `map`, `scan` or `while`, because a State flows only through `state_out`, a child or a carry. A State among the constants is `StateMisused`. A State among the sliced operands or sequences is no tensor, so `AxisMissing` answers at the row (section 13.1). `state_out` takes the State and its new value and gives the State after the step.

The parts of a State are its tensors and its Keys, depth first and from left to right, also those of a tuple inside a tuple. `state_out` takes one operand for each part in this order. A tuple is no operand.

**Reading a State as a plain value has no rule yet.** It is refused with `StateMisused` (entry `state_read` of `[[refused]]`). No operation of version 1 gives the value that a State holds, and no reader takes a State where a tensor or a Key is asked.

## 5 Lengths

### 5.1 Numbers of lengths

The name of a length is a label. Its number is its place in the scope. Lengths are numbered from 0 by first use. For a region walk in this order:

1. the parameters in order,
2. the rows in canonical order (section 10.1), of each row its result ports, then its settings, then nothing else,
3. the ranges of the declarations, in the order of the numbers given so far. A length that is new there gets the next number and its own range is walked later,
4. all lengths that steps 1 to 3 did not reach, as one set. They stand in the entry predicates, in `constraints`, or only in the range of such a length.

Inside a port walk the axes from left to right, inside an expression the left side first. For step 4 the order of a set is not known before the numbers are. So these lengths are numbered together by this rule: try every order of the whole set, also an order that puts a length of `constraints` before one of the entry predicates, write the scope and the interface with their sets sorted, and take the order with the least bytes (`scope`, then `interface`). At most six such lengths are allowed in a region, that is 720 orders. A seventh is refused with `LimitExceeded`, reason `tied lengths`, before any order is tried.

For the signature of a definition walk the operand ports, the result ports, then the settings (a `length` setting names its length), then the ranges in fresh sources. A length that stands only in constraints is numbered by the same least-bytes rule.

A reader never renumbers. Another order is `NotCanonical`, reason `numbering`.

### 5.2 Scope of a region

The scope holds one declaration for each length and one set of constraints.

- `open(range)` is a length that comes from outside. Its range is optional and is then a promise of the caller. It is checked when the region is entered, like an entry predicate. Below, **declared range** means only this range of an `open` length.
- `fresh(range)` is a length that a row makes from data. Its range is needed. The row checks it (section 5.5).
- A range is `low` and an optional `high`, both included. It must hold at least one whole number: `low` is at most `high`. So `-5..-1` may stand for an expression. `3..2` is refused with `ShapeMismatch`, reason `empty range`, also when only a use makes it so.
- No length is below 0. So a literal limit below 0 is `ShapeMismatch`, reason `shape`, in a declaration, in a fresh source of a signature, in a `within` of a single length, and as the k of an `equal` of a single length. An `open` range may have two sides with the same bytes only if they are a number, as in `2..2`. For a length or an expression k write `equal` with k in `entry` instead of `k..k`.

Constraints:

| Case | Says |
|---|---|
| `equal(a, b)` | a = b. The side with the smaller bytes stands first |
| `divisible(a, n)` | n divides a. n below 1 is `ShapeMismatch`, reason `shape` |
| `within(a, range)` | a lies in the range. If the two sides of the range are the same k, byte for byte, a number or any length, it is written `equal(a, k)` and not here. `product(H, W)..product(W, H)` has two sides |
| `conditioned(a, b, premises)` | a = b if all premises hold. The sides stand as in `equal`. The premises may be empty. Then it says a = b, and it stands only if one of its sides is an open product (section 4.4), which `equal` may not hold. If no side is one, write `equal` |

A statement in which a length stands is kept as it is written, also if it is always true: `equal(a, a)`, a `conditioned` with two equal sides, `divisible(a, 1)`, `within(a, 0..)`, and `open` with the range from 0 without `high`. Each has its own digest, and leaving it out gives another design. A use can still answer it with an open check, `ProductTooLarge` or `empty range`.

A constraint in which no length stands is decided at once. A true one says nothing and is refused as a second spelling of nothing. A false one is `ShapeMismatch`, reason `shape`. For `conditioned` only the premises are looked at in this way.

**Assumed and checked.** Inside its own region an entry of `constraints` is an assumption. It answers no comparison and sets no strict bit there. Whoever uses the region as a child checks it. A program root has no caller: its `constraints` stay assumed and no run checks them. A declared range and an entry predicate (section 10.4) are checked whenever the region is entered, also at a program root. So the constraint `equal(N, 2)` and the declaration `2..2` are two designs with two digests, and both may be written. A declared range and an entry predicate are checked at the same moment with the same fault. So between these two there is one spelling: `equal` of a single length and a literal, and `within` of a single length, do not stand in `entry`. They are written as the range in the declaration. This is said of the entries of `entry` themselves and not of their premises. In `constraints`, in premises and in a signature both forms may stand.

Every other spelling of a range or a constraint is `NotCanonical`, reason `spelling`.

The set of constraints is part of R. Inside the region a `conditioned` equality of `constraints` is used only to replace one side by the other, with its premises named. Constraints that are not linear, except a `product` as in section 4.4, are refused. An assumed or found range of a value is no constraint of this format.

A check of a declared range, of an entry predicate or of an entry of `constraints` has three answers. It uses no constraint of the region that enters, also if that region has the same one. Each length has the value of section 5.7. "low is at most a" is true if both are equal by section 5.7 or if both are numbers in this order. It is false if both are numbers in the other order. Else it is unknown, also if low is 0. "a is at most high" is the same. A range is true if both parts are true, and false if one is false. Else it is unknown. `equal` is the comparison of section 5.7. `divisible` is known only for a number. A `conditioned` predicate is true if one premise is false or a = b is true. It is false if all premises are true and a = b is false. Else it is unknown.

If the check is false in a run, the row that enters stops with `ShapeMismatch`, a program before its first row: first the ranges in the order of the length numbers, then `entry`, then for a child `constraints`, each in the order of the set. A range that holds no length with the numbers of the run makes its check false, also as the range of a premise. A child is checked each time it is entered. A child that is not chosen, or that has no lane or round, is not checked in the run. The answers of a record do not depend on that (sections 9.1 and 13.1).

### 5.3 The source of each length in a signature

`lengths` of a signature has one entry for each length number. The entry is a list with exactly one source. No entry is `ShapeMismatch`, reason `unbound length`. Two entries are `ShapeMismatch`, reason `multiple length sources`, also if both would give one number.

| Source | The length is |
|---|---|
| `operand(port, path)` | read from the type of this operand at this axis |
| `setting(slot)` | the value of this typed setting at this use |
| `result(port, path)` | read from the declared type of this result at this use |
| `fresh(producer)` | made from data (section 5.5) |

`path` has one number, the axis. For an axis inside a State or a tuple the numbers of the parts stand before it. The formal type at that place must be `length(k)` itself, not an expression, else `unbound length`. If the type at the use has no such axis, the length has no value yet, and the comparison of this port refuses the row.

If several sources are possible, the definition says which one it has. The definitions of `definitions-v1.txt` use the first that exists of: the first operand axis in port order, a setting, the first result axis. Every other place where the length stands is a check that both are equal, not a second source. It is compared with the earlier places too (rule 8 of section 5.7).

### 5.4 Admission

- A source that needs its own length, a later result, or a value that is not there is `unbound length`.
- The body of a form 1, 2 or 3 definition is a region with its own numbers. Its length is bound at the first place where it stands alone in the body parameters, else in the body yields. For form 2 the body length is the product of the shape. For form 3 it is the axis of the view. These lengths have no entry in the signature.
- A body length that stands neither in a body parameter nor in a body yield, and is not `fresh` there, is `unbound length`. This also holds for an unused row.
- `positions` and `extent` read a length that is bound. A scalar number never gives an axis its length.
- At a `call` or in another child the same rule holds: the first place where the length stands alone in the parameters, else in the yields. `add(N, 1)` gives N no value. An unused row of the child counts too.

### 5.5 Fresh lengths

`builtin` names the registered computation, its input operands, its range, its guard, its fault and its site. The one guard is `within_range`: the number must be at least 0 and lie in the range. `site` is the place of this guard among the guards of the operation, from 0. `row(row, result, path)` is for a definition with a body: the body row that makes the length, in canonical numbers.

The number is made once for each run of the row. The guard comes before any use. If it fails, the row stops with the named fault and gives no result. Each row and each visit has its own length, also with equal numbers. Two results of one row that name one length share it. A lane of `map`, a round of `scan` or a branch may not give out a result with its own fresh length: `multiple length sources`. Through `call` each fresh length of the child is one fresh length of the call.

A possible failure of the guard sets `can_stop`. An overflow while the number is computed is its own fault at its own place.

No operation of version 1 has a fresh source.

### 5.6 The program root

A program root has no caller that declares its results. Each length must stand in a parameter or be `fresh`. Else `ShapeMismatch`, reason `unbound length`. The same region may still be a child.

### 5.7 Comparing lengths

Admission and `can_stop` use one evaluation. It knows nothing but the row. It uses no constraint, no range and no solver to answer a comparison. An answer is true, false or unknown.

1. Replace each length of a signature by the value of its source, and each local by its expression. All lengths have their value before the first port is compared.
2. Calculate closed parts exactly. Take the arm of a decided choice. Run a loop over a closed list.
3. An open part keeps its expression: the operation and its evaluated parts in order. Two open values are equal if their expressions are identical. Else the answer is unknown. A local is its expression, its number does not count. The entry of an open list is named by the number of open loops around it.
4. Only products have a normal form: one whole number and the sorted multiset of the other factors. The factor 1 with one other factor is that factor. The number 0 has no other factors.
5. Two lists of different length are unequal. One unequal pair makes them unequal. All pairs equal make them equal. Else unknown.
6. `and` with a false part is false, `or` with a true part is true, also beside an unknown part. Parts are read from the left. After a part that decides, the rest is not read.
7. A part that has no value behind an undecided condition is equal to nothing, not even to itself.
8. A length that stands alone at several places is compared at each place with its source and with every earlier place. So M, 3 and 4 for one length are refused: M answers nothing, but 3 and 4 are unequal. The same holds for a length of a child, for the one shape of an elementwise definition, for the length T of `map` and `scan`, and for the operands of `stack` and its result.

A comparison that is false refuses the record, also in an unused row, in a branch that is not taken and beside an empty tensor. An unknown one stays as a check of its row in every run: `ShapeMismatch` for lengths, `ElementCount` for `reshape`.

A solver may later answer more questions with the constraints. Its answers are implied, inconsistent, open with a check at run time, or unknown after a stopped search. They change a compiled plan. They never change a stored bit or a digest.

| Row | Answer |
|---|---|
| `f32[D] + f32[H*W]` with `conditioned(D, H*W, [])` in `constraints` | accepted, the check stays |
| `f32[T] + f32[U]` | accepted, the check stays |
| `f32[2,3]` times `f32[4,5]` | refused |

### 5.8 Products

For every shape of a port, every product in a rule and every product in a scope or an entry predicate: count each zero and each open factor as 1, multiply the absolute values. The result must fit i64. Else `ProductTooLarge`. So `f32[0, 65536, 65536, 65536, 65536]` is refused although it is empty. The same check runs again when open lengths get numbers, on import and on specialisation. Lengths that do not fit are refused with `ProductTooLarge` before the first row. This check sets no strict bit and is no fault. A length that a run makes and that does not fit stops the run by a limit (section 13.3).

## 6 Definitions

### 6.1 Signature

`operands` lists the operand rules, `results` the result rules, without the strict token. `one(port)` is one port. `group(minimum)` stands last and only in a primitive: any number of ports, at least the minimum, whose types the text of the primitive fixes. Another place of a `group` or a `repeat` is `DefinitionInvalid`, reason `form`. `repeat(port, count)` is the only result rule of its definition and gives as many equal ports as the expression says. The expression reads only settings and literals. A count of 0 or above the limit `results` is `PortMismatch`.

`children` is `exactly` or `at_least` a number of regions. A definition with a body has `exactly(0)`.

`constraints` hold for every use. They are checks of the row, in the order of the set, after the shapes.

### 6.2 Settings and defaults

A setting has one of five types.

| Type | Value at the use |
|---|---|
| `number(dtype, low, high)` | `number`, with this dtype and inside the limits that are given. A NaN is inside no limit. A limit that every number of the dtype keeps is absent, for example 0 and 255 for u8. Written out it is `NotCanonical`, reason `spelling`. A float dtype has no such limit |
| `numbers(dtype)` | `numbers`, a list of elements of this dtype |
| `axes` | `axes`, axis numbers in the order of the design. No number twice, else `AxisRepeated` |
| `length(k)` | `length`, gives length k of the signature. It is checked like the length of an axis (section 4.4) |
| `literal` | `literal`, the bits of all elements of the result in row-major order, or `common` |

`common` is `zero`, `minus_zero` or `one` in the element type of the result. `minus_zero` is 0 for whole numbers. For bool `one` is true. `common` stands exactly where the element type of the result is a variable. `literal` stands exactly where it is concrete. The other spelling is refused.

`defaults` has one entry for each setting. `required`: the use must have a value. `default(v)`: the design may leave it out, and the record then holds v. `optional`: the use holds `none` or a value. An absent value where it is not `optional` is `SettingInvalid`.

### 6.3 Element variables

Only a definition and its bodies may have an element variable. `elements` lists its domain and its unit class. The domain is a list of concrete types, not empty, in the order of their tags, none twice. Variables are numbered by first use in the operands, then in the results. A variable that stands in no operand and no result is refused. All these are `DefinitionInvalid`, reason `binders`.

A variable stands for the whole precision: element, floor and unit. So all places with one variable have the same floor. Beside a variable in a port the fields floor and unit are absent. `unit_class` absent: this variable takes no unit. Variables with one class number have one unit. Classes are numbered from 0 by first use in the order of the variables. Another number is `DefinitionInvalid`, reason `binders`.

A region that is a body or a child of a body numbers its own variables by first use in its parameters, then in its yields in order, inside a port as the type is written. It does not list domains. The combinations of types it admits are all those that every submitted row admits, also an unused one, an unselected branch and a child. A variable that no parameter and no yield names is refused (`Unsupported`, reason `element type`), because no signature could say what it is.

A reader sees only the rows that stay. So the writer computes the admitted combinations and every `can_stop` once more from these rows alone, in the children too. If the strict bit of a row (section 9.2) differs, the definition is refused with `DefinitionInvalid`, reason `binders`. If only `can_stop` differs, and the row is strict for another reason, nothing is refused, and the answer from the rows that stay counts. An unused row that changes no strict bit changes nothing in the record. Every choice of the domains of a definition must be admitted by its body, else `DefinitionInvalid`, reason `binders`.

For a body the type rule fixes which variable of the signature each of its variables is: form 1 and 2 by the ports in order, form 3 by the operand of each view and by the results.

If the variables are not used for an operation, it is registered as one definition for each concrete type.

### 6.4 The four forms

| Form | `type_rule` | `semantics` | Work |
|---|---|---|---|
| 0 primitive | `builtin(name)` | `builtin(name)`, the same name | the text in `numeric_rules` |
| 1 match | `match` | `region` | ports fit the signature, then the body runs once on the operands |
| 2 elementwise | `elementwise` | `region` | all operands and results have one shape. The body runs once on them as one axis. The result gets the shape back |
| 3 table | `table` | `region` | the rule of section 6.5 |

The name of a builtin is `dialect/name@version` of its own record. `worker(digest)` in either field is a reviewed program under its digest. `opaque` is section 6.14. `none` means that no meaning is given: such an operation can be described and not used. Another pair is `DefinitionInvalid`, reason `form`. The form is not stored in M. It follows from the two fields.

### 6.5 Tables

A table is the number of operands of the signature and a list of 1 to 256 instructions.

| Instruction | Does |
|---|---|
| `let(e)` | appends the value of e to the locals |
| `need(e, f)` | e must be true. Else the fault f |
| `gives(e)` | the shape of each result. Exactly one, before `emit` |
| `open(k)` | uses operand k, a Key, closes it and appends its two words as a new operand of type u32[2]. Section 6.13 |
| `emit(count, arguments)` | runs the body. Exactly one, last |

`need` takes `ShapeMismatch`, `AxisMissing`, `ElementCount`, `NotPermutation`, `SettingInvalid` and `EmptyAxis`. The first five are type errors: decided false refuses the record. `EmptyAxis` never refuses. It is a fault of the run, also for a literal 0.

Without a count the body runs once and gives all results. With a count n it runs for r = 0 to n-1 in this order. r is a new local after all others. Round r gives result r. The count is an expression over settings and literals.

Arguments are the operands of the body, in order. The strict token comes after them.

- `view(k, groups)` reads operand k. `groups` is a list of lists of digits, one list for each axis of the body operand. A digit is (extent, step). The axis length is the product of its extents. The element at a place is found by adding coordinate times step over all digits, with the last digit of a list running fastest. Step 0 repeats. For a view that is not empty the sum of (extent - 1) x step must be below the number of elements of the operand. This is proven once when the definition is registered. It sets no bit.
- `scalar(t, e)` is a new number of type i32, i64, u32 or u64. If the value does not fit, the row stops with `IntegerOverflow` before this round.

The result of the body has the elements of the declared shape in row-major order. If the body result has several axes, their lengths multiply to the same number, and the elements keep their order.

### 6.6 Expressions

The types are `int` (i64), `bool`, `digit` and lists of one type. An empty list names its item type. Slots count from 0.

| Expression | Value |
|---|---|
| `int`, `local`, `setting`, `declared`, `shape(k)` | a number, a local, a setting, the shape of result 0, the shape of operand k |
| `list(type, items)`, `range(n)` | a list, the numbers 0 to n-1 |
| `each(l, e)`, `keep(l, e)` | e for each entry, the entries for which e is true. The entry is the next local inside e and is gone after it |
| `at(l, i)`, `count(l)`, `product(l)` | entry i, the number of entries, the product (1 if empty) |
| `stride(l, i)` | the product of the entries after i. i must be a place of l |
| `find(l, v)`, `permutation(l)` | the first place of v, whether l holds each of 0 to count-1 once |
| `add`, `sub`, `mul`, `mod`, `power` | whole numbers. `mod` as in section 7.3. The exponent is at least 0 |
| `equal`, `less`, `and`, `or`, `not` | conditions. `equal` takes two values of one type, `less` two numbers |
| `choose(c, a, b)` | a if c is true, else b. Only the chosen one is evaluated |
| `bits(x, at, n)` | n bits of x from bit `at`, x at least 0 |
| `digit(extent, step)` | a digit, both at least 0 |

A setting `number` is read as an exact `int`, or as a `bool` if its dtype is bool. `numbers` and `axes` are lists of `int`. A `length` setting is its value. A `literal`, an optional setting and a float setting cannot be read.

Parts are evaluated from the left. A list has at most 256 entries. Every number that is reached fits i64. That no reached expression fails (a place outside, a divisor below 1, a value not found, a number outside i64) is proven when the definition is registered. If one fails later, the definition is wrong: the run stops without an answer and its claims are withdrawn. It is no fault of the program.

### 6.7 How many results

The number of results is known from the settings before the rule runs. Only results of the signature are counted. The strict token is added after them.

### 6.8 Effects and control

- `channels`: the named channels that the operation writes to, in the order of their token operands. The strict channel is never listed.
- `total`: section 6.10. `deterministic`: equal operands give equal results.
- `replay`: `pure` (may run again), `idempotent` (a second run with the same identity changes nothing), `none`.
- `control`: which control rule of section 7.2 the operation has, else `none`.

An operation that says nothing about an effect has none. What is seen and not declared is a mistake of the definition. `flow` says how information moves along the time axis: `tokenwise`, `causal_mix`, `scan_state`, `global`, `stochastic`, `opaque`, or `derived` from its body or children. A design claims nothing by it. A checker compares it.

### 6.9 Numbers, NaN, order of operands

- The working float format is f64, for every float element type. An operand is widened exactly. The result is rounded once to nearest, ties to even, to f64 and stays f64. Only `cast` rounds to the format of its target. A plan that calculates in f32 is a lowering and is compared under its own rule.
- `numerics`: `reduction(e)` holds the expression for the number of terms at the use. It is evaluated like an expression of a table. 0 is a real count of 0 terms.
- `nan`: `respects` if replacing a NaN operand by another NaN changes no result except the bits of a NaN. Else `observes`. If nothing is said it is `observes`. A definition that says `respects` and whose body observes is refused as `DefinitionInvalid`, reason `claim`.
- `commutes`: pairs of operand numbers, the smaller first, sorted, that may be exchanged without changing anything but the bits of a NaN. Another order or a number without an operand is `DefinitionInvalid`, reason `claim`. Only the view uses it.
- `numeric_rules`: the normative text of a primitive and its possible faults in the order in which they are checked. For forms 1 to 3 the text is empty and the list is empty, because the body says it. The faults are part of M.

### 6.10 The claim about the whole call

`total` true says that every admitted call ends with a result. For form 0 it is the entry of `v1.toml`. For forms 1 to 3 it is computed, and another value is refused (`DefinitionInvalid`, reason `claim`). It is true exactly if all of this holds: form 1, no setting, no child, no channel, deterministic, every axis in operands and results is a `length` and all of them are different, no constraint, no fresh source, `body_total` present and all its entries true. Else it is false.

### 6.11 The promise about the body

`body_total` is absent (no promise) or a list of Booleans, one for each choice of element types, with at least one true. The first variable of the signature changes slowest. Each variable runs through its domain in tag order. A definition without a variable has one entry. True says: after the rule has passed, every call of the body with these types ends with a result, for all lengths, values and rounds. A primitive has no promise. A wrong length or a list without a true entry is `DefinitionInvalid`, reason `claim`.

### 6.12 Body, formal definition, dependencies

`semantics = region(digest)` is the R of the body. `formal` is the digest of a formal definition, if there is one. Code enters only by the plain BLAKE3-256 digest of its exact bytes.

`dependencies` lists every digest that a field before it names, once, at first use, with its kind: `meaning`, `region` or `code`. The digests inside a named record are not listed. A definition never reaches itself.

One (dialect, name, version) has one M in a profile. A changed record needs a new version. The registry is not part of any digest: a new operation changes no old design.

### 6.13 Rights

A valid record is no permission. Before any row is dropped, the reader asks the registry of the profile whether exactly this M is approved for each of these rights that a used definition needs, itself or through a definition it uses:

- a `body_total`, with evidence for each true entry,
- the use of `open`, `key_open` or `key_close`.

Without the right the whole definition is refused with `NotApproved`. A promise is never read as false instead. A name, a version or a wrapper gives no right. A definition that only calls an approved one needs no Key right. A program that uses one of the three itself is refused in phase 7. An operation is known by its approved M, never by its name.

### 6.14 Opaque operations

An opaque operation has `type_rule = worker(d)` and `semantics = opaque(abi, implementation)`, all three plain BLAKE3-256 digests of the exact bytes. Its ports have full types. Without a declared contract its channels are `[named("foreign")]`, `total` false, `deterministic` false, `replay` none, `nan` observes, numerics `opaque`. Its row always has the strict token unless `total` is true, and it may have an `instance`. Version 1 registers none.

### 6.15 From `definitions-v1.txt` to a record

A block `definition` becomes this record. Fields not named here have the same value for all: channels empty, deterministic true, replay `pure`, control `none`, nan `respects`, `numeric_rules` empty text and empty list, formal absent, children `exactly(0)`.

| Line | Field |
|---|---|
| `definition dialect/name@version` | dialect, name, version |
| `element V: domain: class` | one entry of `elements`, in this order. The class `none` is an absent `unit_class`, a number is the class |
| `operand T`, `result T` | `one(port)`, role `value`, no name |
| `results T: e` | `repeat(port, e)` |
| `setting name: type low high: presence` | one setting and its default. The name is a label. The two limits may be missing. `none` or a missing one is an absent limit |
| `constraint c` | one entry of `constraints`, written like the text after `where` in section 2.11, with the lengths of the ports. Without such a line the set is empty. No block of `definitions-v1.txt` has one, the examples do |
| `rule` and the lines after it | `type_rule`. `let e`, `need e else fault`, `gives e`, `open k`, `emit count [arguments]` |
| `flow`, `numerics`, `commutes` | the fields of this name |
| `promise all` or `promise floats` | `body_total` with true for all choices, or for those choices with only float types. Without the line it is absent |
| `body name` | `semantics = region(R of this region)`, and the one dependency |

`total` follows from section 6.10, `lengths` from section 5.3.

A block `region name(parameters) -> yields` becomes a region. A line is `results = operation[settings]{children}(operands)`. An operation without a dialect is the primitive of this name, version 1 or the one after `@`. `def:name` is the definition of this name. Settings stand in slot order. `-` is an empty list and `absent` an absent setting.

- A `number` is written in decimal, `true` or `false`, or as `0x` and its exact bytes. A decimal float is rounded to the nearest value of its type, ties to even.
- `numbers` and `axes` are written with spaces between the entries.
- A `literal` is an element type and the elements, as in `i64 1 2`. `common zero` is a `common`.
- A `length` is a number or a capital letter.

 The strict token is not written in the text. Section 9 adds it, in the order of the lines. Yields have the role `value`. All scopes have open lengths without ranges and no constraints.

A `primitive` of `v1.toml` becomes a record in the same way: `text` and `faults` are `numeric_rules`, `type_rule` and `semantics` are `builtin` with its full name, `body_total` and `formal` are absent, no dependencies, no channels, deterministic, replay `pure`. In its `operands` and `results`, `one` and `group` are the rules of section 6.1. Its `elements` and `settings` have the form of the lines `element` and `setting`. `flow`, `total`, `nan`, `numerics`, `commutes`, `control` and `children` are the fields of these names. An entry of `commutes` is the two numbers of a pair. The fields `stops` and the inventory names do not enter.

## 7 Primitives

### 7.1 How to read a primitive

The text in `v1.toml` is the rule. Shapes named there are checked as in section 5.7. An element type outside the domain is `Unsupported`. A primitive with `group` operands or results takes any types there that its text allows. An operation that is not listed is refused with `Unsupported`, reason `operation`. Each primitive needs at most the memory of its operands and results and works through each element once, `exp` and `sqrt` with a bounded number of steps.

### 7.2 Control

| Operation | Operands in order | Children | Results in order |
|---|---|---|---|
| `call` | arguments | one | results of the child |
| `scan` | carries, sequences, constants | one: carries, one element of each sequence, constants. It gives the next carries, then one element of each stacked output | last carries, stacked outputs |
| `map` | sliced operands, constants | one: one slice of each sliced operand, constants | each result stacked |
| `cond` | one bool[], arguments | two: first for true, second for false | results of the chosen child |
| `switch` | the index, arguments | one or more, in order | results of the chosen child |
| `while` | carries, constants | two. The test takes, in order, those carries and constants that are no Key, State or token, and gives one bool[]. The body takes all of them and gives the next carries | carries |

After these the strict token is the last operand and the last result, if section 9.2 asks for it.

- The settings `carries`, `sequences` and `sliced` are the group sizes. The rest of the operands are the constants. If the sizes and the ports do not fit, it is `PortMismatch`, reason `count`.
- A `scan` has at least one sequence. A loop over a plain count T reads `positions(T)`. A scan without carries is allowed. A `map` has at least one sliced operand (entry `map_without_slices` of `[[refused]]`). Zero is `SettingInvalid`.
- One `axis` holds for all sequences or sliced operands and is the place of the new axis in every stacked output. The slice and the element of an output have this axis removed. Another layout is an explicit `transpose`. An axis that an operand or an output does not have is `AxisMissing`.
- The first sequence gives the length T. Every other one, and every stacked output, is checked equal. An open pair is a check of the row, before the first round.
- The types of a carry, a State or a token are the same before and after. A stacked output is a tensor.
- With T = 0 no round runs. The carries go through, the outputs are empty, and the child is still checked and still counts for section 9.1.
- Lanes are ordered. The fault of the first lane that has one is the fault of the row. The order of rounds is the direction. An output stands at the place of its input in both directions.
- The condition of `cond` and of the test is bool. A float is refused. The index of `switch` is one number of i64, i32, u64 or u32, compared exactly with 0 and the number of children. Outside is the fault `SwitchIndexOutside`, before any child, also if the result is not used. If the index is a literal of a `const` row with such a value, the record is refused with that name.
- `cond` and `switch` run one child. All their children have equal parameter and yield types.
- A `while` stops after the body has run `maximum` times and the test is still true, before the body runs again: `LoopBoundExceeded`. The test never sees a Key, a State or a channel. It may stop.
- A Key, a token and a State may go into all children of `cond` and `switch`.

### 7.3 Scalars

The operands and results have the shape `[]`. Whole numbers are exact. `add`, `sub`, `mul` give `IntegerOverflow` if the exact result does not fit the type. Wrapping exists only as `wrapping_add`, never as a mode. `mod` and `quot` round down: for b above 0, a = q x b + r with 0 <= r < b. -7 by 3 gives q = -3 and r = 2.

### 7.4 Casts

`cast@1` is exact, except between floats. `cast@2` rounds a float to a u64. `cast@1` still refuses 1.5 with `NotExact`. The largest f64 below 2^64 is 2^64 - 2048, so `cast@2` never rounds up to 2^64. -0.5 rounds to 0 and is accepted. -0.6 rounds to -1 and is `NotExact`. A quantizer that must not stop on a large value chooses the arm before the cast.

### 7.5 Keys

`rng_split` into n children, 1 to 2^32: child i is the block function on (key, i), and it does not depend on n. More results than the limit `results` are refused before anything is allocated. Zero children have no record. `fold_in` is the block function on (key, d). The body in `definitions-v1.txt` is the block function, Threefry2x32 with 20 rounds.

### 7.6 Conditions and reductions

- `where` takes the first value if the condition is not zero. A float condition is allowed. +0 and -0 are zero. **A NaN is not zero, so a NaN condition takes the first value.** The condition has the shape of the values or the shape `[]`.
- `where` on Keys, tokens, States or opaque values is refused.
- `lt` and `ge` take no Boolean. With a NaN the answer is false. The result is bool, or 1 and 0 in a float type.
- `reduce_max` takes floats only. A NaN gives a NaN. +0 is larger than -0. An empty reduced axis is `EmptyAxis`.
- `reduce_sum` starts with its start value and adds in row-major order of the reduced axes. An empty one gives the start.

### 7.7 What is refused

`rng_bits`, `bernoulli`, `sample`, `bitcast`, `emit` and `fault` of the inventory have no rule here. They are `Unsupported`. `[[refused]]` lists three uses that wait for a rule.

## 8 Nodes

### 8.1 Attributes

`settings` has one entry for each setting of the signature, in slot order. A `number` holds its dtype and its exact bits, also for a value that looks like a default.

### 8.2 Instance

`instance` tells equal calls of one block apart. It is allowed only on a row with a child and on an opaque operation, else `SettingInvalid`. Absent and 0 are two values. It counts for D.

### 8.3 Children

A child is a closed region. Everything from outside comes through its operands. The parameters fit the operands and the yields fit the results: the same element, floor, unit, rank and constructors, with element variables bound as in section 5.4. Axis roles, port roles and names need not be equal. The digest of each child stands at its place, also if two are equal.

### 8.4 Order of operands

Operands keep the order of the design. `add(a, b)` and `add(b, a)` are two nodes. Only the view may exchange them.

## 9 Order

### 9.1 Which rows can stop

Every writer and every reader computes `can_stop` for each submitted row, before unused rows are dropped. It reads only the definitions, the types of operands and results, and the settings. It never reads a stored bit, a contract, a found range or a proof. It reads the declared ranges, the entry predicates and the `constraints` of a child only as the checks of step 1. The answer is not a field of any record here. It decides where the strict token goes.

1. Do all checks of section 13.1 for the row. If one of them is open (sections 5.7 and 6.5), `can_stop` is 1. Such checks are the shapes of the ports, `constraints` of the definition, each `need`, the shape of `gives`, the range of each `scalar`, the guard of a fresh length, each declared range, each entry predicate and each entry of `constraints` of a child (section 5.2), and the sign of a length in a result port or a setting of the row (section 4.4). An operand has its type from the row or the parameter that made it and was looked at there. `EmptyAxis` counts as open unless it is proven true.
2. A `scalar` is an open check if its value is open. In a repeated `emit` each round is looked at.
3. If the definition has a `body_total` that is true for the element types of this row, and the right to it, the answer is 0.
4. Else look at the operation with the element types of this row. For a primitive use `stops` of `v1.toml`: `0` is no, `1` is yes, `integers` is yes for a whole-number element, `cast` is no for two equal types, for a bool operand and for float to float, else yes. `children` is yes if one row of a child can stop with these types, also in a lane or round that may not exist. That a child takes the strict token (section 9.2) is no reason here. It is a reason of its own for the strict bit.
5. For a definition with a body the answer is yes if one row of the body can stop, with the element types of this row in place of the variables. Lengths of the body stay open. The same holds for children of these rows. It is also yes if the body itself has a declared range, an entry predicate or an entry of `constraints`, because it is checked in every run and refuses no use.
6. In a region with element variables, the answer of a row is yes if it is yes for one of the combinations that the region admits (section 6.3).

A later proof may drop a check from a compiled plan. It changes no record.

### 9.2 Which rows carry the strict token

A row is strict if `can_stop` is 1, if it writes to a channel, if it is not deterministic, or if one of its explicit children takes the strict token.

A region takes and gives the strict token if one of its submitted rows is strict, or if its place asks for it:

- all children of a `cond` take it if one of them needs it,
- all children of a `switch` and of a `while` take it.

A child of `call`, `map` or `scan` takes it only for its own rows. No other region has it: a strict port without a reason is `OrderMismatch`, and so is a missing one. A region that takes the token only for its place hands it through.

The strict rows of a region form one chain in the order in which the design evaluates them. If a design has no such order and the order can be seen, it is refused. The writer does not invent one.

Inside a definition the token is private. A program that uses `matmul` on f32 has no token for it, although its body has one. The token of a row then begins and ends inside the call.

### 9.3 Its place

The strict token is the last parameter, the last yield, the last operand and the last result. Its port is `port(token(strict), value, none)`. A signature does not list it. The first strict row takes the parameter. Each next one takes the last result of the one before. The last yield is the last of them, or the parameter if the region has no strict row.

### 9.4 Named channels

A named channel is an ordinary port with a token type. Its place is fixed by the signature. A token is used exactly once. A program root yields the last token of each channel that it takes. A token goes through every region, branch and round that may use it. A lost or doubled token is `TokenMisused`. The first effect that happens before a fault stays.

## 10 Regions

### 10.1 Canonical rows

The design says which evaluations are shared. Two uses of one evaluation are one row. Two equal calls that the design keeps apart are two rows with one D.

Walk from the yields in order, the strict token last. Visit the operands of a row in port order, the strict token last. When all are done, append the row, once. Its children are regions of their own. The order of appending is the canonical order. A row that this walk does not reach is dropped after all checks. A strict row is always reached through its token.

### 10.2 Yields

A yield is a port and a reference. The type of the port equals the type of the source, else `ShapeMismatch`, reason `shape`. Role and name are those of the yield. A region has at least one yield, and `observations` has one entry for each, else `PortMismatch`, reason `count`. One source may be yielded twice, but not a Key or a token.

### 10.3 State

`states` has one entry for each parameter with the role `state`, in the order of the parameters: the parameter and the yield that holds its next value. The yield has the same type and role. No yield stands there twice. `starts` and `resets` have one entry for each of them. `given`: the run brings the first value. `zeros`: all zero, only for tensors. `literal`: the bits, only for a tensor whose axes are literals. A reset is the start again, `zeros`, a literal, or `never`. Another shape of these is `StateMisused`.

Each of them has one spelling. A `literal` whose bits are all 0, also one without elements, is written `zeros`. The bits of minus zero are not all 0, so it stays a `literal`. A reset to the value of the start is written `start`, never `zeros` beside `zeros` or the same `literal` twice. Another spelling is `NotCanonical`, reason `spelling`.

Only a program root has entries here. A State that passes through a child has the role `value` there.

### 10.4 Interface

`observations` has one entry for each yield: `completion` (seen when the program ends), `event` (at each event of its channel), `checkpoint` (at each stored step). The usual one is `completion`, also for the strict token. `entry` is the set of predicates that are checked when the region is entered.

### 10.5 Nesting

A region that the root runs has level 1. A region that this one runs has level 2. Level 64 passes, level 65 is `LimitExceeded`, reason `nesting`. The body of a definition does not count for the design that uses it. It is counted by itself, as if it were a root.

## 11 View

The view digest helps to find similar designs. It is no identity and proves nothing. It is computed for nodes and regions from the leaves up. Its context is `w1 air-se/3 view ` and then `node` or `region`. Its tuples are `view_node` and `view_region`: the fields of D and R with the name of the algorithm `nan-canonical/1` and of the projection `nan-as-a-fact/1` after the schema digest.

1. A node respects NaN if its M says `respects` and all rows in all its children respect it. The body of a definition is not looked at again.
2. A reference to a parameter is the ordered one. In a node that respects NaN, a reference to a node holds its view digest. In another node it holds D.
3. In a node that respects NaN, for each pair (i, j) of `commutes` in order: if the bytes of reference j are smaller than those of reference i, exchange them.
4. `children` holds the view digests. For a `scan` or a `while` that does not respect NaN it holds the ordered digests.
5. A region holds references to its nodes with their view digests.

## 12 Exchange

To hand a region to somebody else, write one `exchange`: profile, schema digest, the R of the root and a table. The table has one entry for each record that the root reaches: every P, D and R, every M, and the records of all bodies. A P is reached only by the reference of an operand or a yield. A parameter that nobody reads stands in its region with its port, and its P is not in the table. An entry is the tag, the digest and the exact input of the hash. Entries are sorted by the tag number of `record_tag`, then by the digest as unsigned bytes. No entry is missing, double or left over. Code and formal definitions are named by digest and do not stand in the table. Storage objects, evidence, names and learning records are never in it. They travel beside it under their own IDs.

## 13 Reading and refusing

### 13.1 Order of the checks

A reader gives exactly one answer. It works in phases. The first phase that finds a mistake answers.

1. **Envelope.** Size, then the outer count of fields and the bytes of the profile and schema fields, then the profile text, then the schema digest.
2. **Bytes.** The rest of the exchange from the first byte to the last, then each entry in the order of the table against the type of its tag. Fields are read in order, depth first. At one value: first the count against its limit, then the count against the bytes left (each field needs at least 8 bytes), then the count against the type, then each field. For a sum the tag comes before the fields. For a set or a table all entries are read, then `Duplicate` is looked for, then the order. `NotCanonical`, reason `spelling`, is checked after a value is read whole: a `dim`, a `constraint`, a `length`, a `setting_type`, a `start` or a `reset`, with the rule for its own case. What may not stand in `entry` is checked after the `interface` is read whole, and a reset that repeats its start after the `region` is read whole.
3. **Table.** Order and doubles of the table were checked in phase 2. Then for each entry in order: its digest. Then for each entry in order and each digest in it in field order: that it is there with the right tag. Then cycles. Then surplus.
4. **Definitions.** Each M, in the order of the table: `form`, `binders` (the variables, then the unit classes, then the numbers of the lengths), `defaults`, each operand and each result as at one port below, the lengths (`unbound length`, `multiple length sources`, then their ranges as at a declaration below), the constraints as at a scope below, `rule`, `dependencies`, the numbers in the claims. The check of its body is phase 5 for that region, then the admitted types and the claims.
5. **Regions.** From the leaves up: a region after the regions of its children and of the bodies its rows use, else in the order of the table. In one region: the parameters in order, the scope, `states`, `starts`, `resets`, `interface`, then each row in canonical order, then the yields. Then over the whole region, each step looking at the whole region before the next one begins: `StateMisused` for the state links, then a State among the constants of `map`, `scan` or `while`, Keys, tokens, `Unsupported`, reason `element type`, if no combination of element types is left (section 6.3), the nesting, the strict chain, the numbers of the lengths. For Keys and for tokens look first at the sliced operands, sequences and constants of `map`, `scan` and `while`, then at the number of uses.
6. **Rights.** Section 6.13, in the order of the table.
7. **Program.** Section 5.6, no element variable, no Key primitive, only if the root is used as a program.

At one port: a type that may not stand there (`Unsupported`), then its role or name (`PortMismatch`), then a length number that does not exist (`Dangling`), then the floor, then a divisor below 1, then `ProductTooLarge`, then an open product where none may stand (section 4.4), then a negative length.

At the scope: each declaration in the order of the numbers, then each constraint in the order of the set. At `interface`: each entry predicate in the order of the set. A premise goes through all these steps before the constraint that holds it begins. The steps: a length number that does not exist (`Dangling`), a `fresh` length in an entry predicate or in the range of an `open` length (`ShapeMismatch`, reason `unbound length`, because it is not there yet), a divisor below 1, `ProductTooLarge`, an open product where none may stand, a literal limit below 0 (`ShapeMismatch`, reason `shape`, section 5.2), a range that holds no length (`empty range`), a false constraint without a length (`ShapeMismatch`, reason `shape`), a `conditioned` without a premise and without an open product (`NotCanonical`, reason `spelling`). As at a port, each step looks at the whole declaration or constraint before the next one begins. For a `conditioned` that is its two sides. In a `divisible` a number n below 1 is a divisor below 1.

At one row, in this order. Each step looks at the whole row before the next one begins.

1. The operation is one that may be used (`Unsupported`).
2. The number of settings (`PortMismatch`).
3. Each setting in slot order: its type and range (`SettingInvalid`), then for a `length` a number that does not exist (`Dangling`), a divisor below 1, `ProductTooLarge`, an open product and a negative length, as at a port. Then the instance (`SettingInvalid`).
4. `AxisRepeated`, in slot order.
5. The number of children, then of operands, then of results (`PortMismatch`).
6. Each operand reference: it is a parameter of this region, or a node with this result port (`Dangling`, reason `port`).
7. Each result port by itself, as above.
8. Element types, operands then results (`Unsupported`).
9. Units (`UnitMismatch`), then floors (`FloorMismatch`), in the same order.
10. Shapes, operands then results: constructor, rank, then each axis (`ShapeMismatch`). A State where the rule has no State is `StateMisused`, here and in every comparison of two types. Then, for form 0, what follows after this list.
11. `constraints` of the definition in the order of the set, each in the three steps of an entry at a child (below), then the instructions of a table in order. The first `need` that is false answers with its own name. `ProductTooLarge` comes at the first expression that reaches it.
12. The lengths that the row leaves without a source, or with two.
13. For `switch`: an index from a `const` row that is outside (`SwitchIndexOutside`).

Step 10 for form 0. Two types are compared as a whole: constructor, element with floor and unit, rank, then each length. A difference is `ShapeMismatch`, reason `shape`.

| Operation | Checks in order |
|---|---|
| `call` | the child |
| `cond`, `switch` | the children in order, each with the operands after the first |
| `map`, `scan` | no sliced operand or no sequence (`SettingInvalid`, reason `type`). The group sizes against the ports (`PortMismatch`, reason `count`). For each sliced operand or sequence, then each stacked output: it is a tensor with this axis (`AxisMissing`), and its length against the first one. Each carry against its result. The child |
| `while` | at least one carry, and as many results (`PortMismatch`, reason `count`). Each carry against its result. The test, then the body |
| `state_out` | the first operand is a State (`StateMisused`). One more operand for each part of section 4.10, and one result (`PortMismatch`, reason `count`). Each value against its part. The State against the result |
| `index` | the operand has an axis (`AxisMissing`). The result has the other axes |
| `stack` | each operand against the first one, with the element of the result. The result has the new axis 0 with the number of operands as its length |
| `const` | all axes are literals and a `literal` has the bytes of all elements (`SettingInvalid`, reason `type`) |

At a child: the number of parameters and of yields without the strict token (`PortMismatch`, reason `count`), then each parameter against its operand, then each yield against its result. Before the first comparison each length of the child gets its value from the first place in the parameters, else in the yields, where it stands alone. Then each parameter and each yield is compared, by rule 8 of section 5.7. An element variable is bound at its first place and compared at every other one. Then the checks of section 5.2 with these lengths: each declared range of the child in the order of its lengths, then each entry predicate, then each entry of its `constraints`, both in the order of the set. A false one is `ShapeMismatch`, reason `shape`, also in a child that is not chosen or has no round. An unknown one is an open check of the row. Each of these is finished before the next one begins, in three steps: a product that does not fit with these lengths (`ProductTooLarge`), a range whose two limits are numbers here and that holds no length (`empty range`), the comparison. The first two look at the whole entry with its premises, so an empty range is refused also where it would only make a premise false. A length of the child that no parameter and no yield binds is unknown here and is found in step 12, also if only an unused row of the child names it.

A writer that builds a design makes the same checks on all submitted rows, before it drops an unused one. A mistake in an unused row, an unselected branch or a loop without rounds refuses the design. The answer follows the submitted design, also if its finished record would equal a clean one. What phase 2 refuses in a value, a second spelling for example, a writer looks for in the whole design with all children, before any other check: first every second spelling, then a set with one entry twice, then a count, a length or a depth over its limit. The order of two sides and of a set it makes itself. `equal(N, M)` and `equal(M, N)` are one entry twice. A writer has no table and no canonical order yet. So it takes the rows of a region in the submitted order, and before a region all children of its rows in this order. Declarations, constraints and entry predicates it takes in the order in which the design gives them.

A reader rebuilds every tuple and every digest and compares the bytes. Data that it does not know and that carries no meaning is kept as it is, or the original stays read-only. An unknown needed part blocks the use. A refusal, a stopped search or a limit proves nothing about the design.

### 13.2 The table

`[[refusal]]` in `v1.toml` holds name, reason and condition. A message names the reason and the place: for a length its number and the places of its sources.

### 13.3 Faults of a run

`[[fault]]` lists the named stops of a run. They happen in this order: a row stops before a later row begins. Inside a row: the open checks in the order of steps 10 to 12, but those of a child from section 5.2 when it is entered, then for each round of `emit` its scalars from left to right, then the body. Inside a primitive: the faults in the order of its list. A `need` that is false at run time gives its own name at its row. Effects before a fault stay. A fault happens also if nobody reads the result.

A fault is part of the meaning. A stop by a budget, a missing device, a broken checker, or a length made in the run whose product does not fit i64 is not. It is reported in another way and never as a fault or a value. The tag of a fault never changes. A new fault needs a new schema.

### 13.4 Limits

`[limit]` holds the largest allowed value. The largest value passes, one more is refused with `LimitExceeded`. `text`, `rule_text` and `literal_bytes` count bytes. `type_depth`, `length_depth` and `expression_depth` count nested values of `type`, `dim` or `constraint`, and `expr` or `expr_type`. A value without one of its kind inside has depth 1. A reader checks a count before it allocates. It works without recursion of the machine, so that the depth of a hostile record cannot break it. A user or a request may set lower limits. They are no part of the format, and their refusal says so.

### 13.5 Private test operations

`mf.test/emit@1`, `mf.test/same@1` and the fault `WriteRefused` stand only in the worked record of `examples-v1.txt`. No published profile holds them. They are no registration of the inventory operation `emit`.

## 14 Learning

A learning rule, a training site and a training root have their own format, learning/1, with its own schema. It is not published yet, so nothing may be written with it. Its three contexts and the first fields of each of its tuples stand in `[learning]`: the learning schema digest, the profile text, the schema digest, in this order. For this format they are `air-se/3` and the digest of section 1.1, once.

Its records name records of this format by their ordered digests: M for the rule of an operation, R for the rule of a region boundary, D for a site, R for a training root. They number the parameters by position and the rows by first visit of the walk of section 10.1, that is when a row is reached, not when it is appended. A learning record never changes a digest here, and never adds, drops or reorders a row.

## 15 Interface bytes

Two functions return bytes, not digests. A client names the profile and the schema when it asks.

- `signature_v3(profile, schema, inputs, results)`: the tuple `boundary_signature` with the kind `signature`. The ports stand in order, without the strict token. The scope has the lengths in the order of first use in the inputs, then in the results.
- `state_spec_v3(profile, schema, state)`: the same tuple with the kind `state`, no inputs and one result, the port of type `state` with its role.

A source of a length cannot be seen in these bytes alone. The caller checks it against the enclosing signature or region. The older interface with the context `mf-air boundary signature 1` stays as it is for its clients. One client uses one of the two. Neither is chosen by trying.

## 16 From air-se/2

A conversion makes a new record and keeps the old one. Both roots are written down. Equal names prove nothing. What cannot be recovered is not guessed, and the old record stays readable.

| air-se/2 | air-se/3 |
|---|---|
| packed setting words | typed settings, section 6.2 |
| shift and axis of `roll` in one word | `axis` u8 and `shift` i32, from -2^23 to 2^23 - 1 |
| `const` with one word for all elements | the bits of every element. f64 and i64 have all 64 bits |
| masks of axes | `axes`, a list. From a mask: increasing order |
| `reduction(0)` | the expression for the reduced axes |
| `numerics` and `commutes` beside M | inside M |
| fault classes beside M | inside M |
| the test field `test_form` | does not exist |
| lengths with names | numbers and sources |
| `Tensor[]` refused where a scalar is asked | one form, `[]` |
| legacy limit of split children | 1 to 2^32, and the limit of ports for one row |
| tuple and projection nodes | no node, ports |
| weights | parameters with the role `parameter(slot, instance)`, so a design with weights has a root |
| `f32[65536,65536,65536,65536,0]` accepted or refused by the order of its axes | refused with `ProductTooLarge`. The old record keeps its reader |
| a State read as a plain value | refused (section 4.10) |

A NaN in the condition of `where`, the order of sums, the single rounding of each step and the f64 working format are the same in both.

## 17 Weight formats

Four rules unpack stored weights inside a program. They are ordinary definitions of `definitions-v1.txt` and use only operations of version 1. The record that says how packed bytes lie in a file is `packed_layout@1` in `schemas/air-storage`.

| Definition | Operands | Settings | Result |
|---|---|---|---|
| `digits@1` | words[R, P] of u8, u16, u32 or u64 | base, count of digits in a word, `high` (the first digit is the highest), `twos` | codes i64[R, C] |
| `bits@1` | bytes u8[R, P] | width 1 to 32, `twos` | codes i64[R, C] |
| `group_dequantize@1` | codes S[R, C], zero points S[R, G], scales F[R, G] | group g | F[R, C] |
| `codebook@1` | tables E[M, J, K, D], indices u32[R, B, M] | none | F[R, C] |
| `codebook_scaled@1` | the same and a scale E[R] for each row | none | F[R, C] |

- Every row begins with a new word or byte. For one stream over the whole tensor use R = 1 and a `reshape`.
- (P - 1) x count < C <= P x count. 8 x P - C x width is 0 to 7. (G - 1) x g < C <= G x g. (B - 1) x D < C <= B x D. Else `ShapeMismatch`.
- `twos` needs a base 2^w with w from 1 to 32, else `SettingInvalid`.
- `group_dequantize` takes (q - z) without overflow, casts its size exactly to F, multiplies by the scale and rounds once to F. A difference that F cannot hold is `NotExact`.
- `codebook`: J is 1 (one table for all blocks) or B (one for each block). M tables stand in one tensor, made with `stack` if they are stored one by one. The first table entry is widened exactly, each next one is added in order with one rounding to F, then the scale is multiplied with one rounding. F is f32 or f64, E is f32, bf16 or f16, so that widening is always exact.
- An index outside a table is `IndexOutside`.
- The codes, tables and scales are stored, not computed in the run. A file reader also refuses what section 19 of `schemas/air-storage` lists, a scale that is not finite or not above 0, and a decoded value that is not finite. A program does not check these.

## 18 What is not decided or not here

- How a State is read as a plain value (4.10). Units of a comparison and of a condition (4.3). A `map` without a sliced operand (7.2). All three are refused, each by one entry of `[[refused]]`.
- Which operations take a unit at all (4.3 and the unit classes), and whether the units of a definition are checked in its body. The start and reset values of a State (10.3) and the least delay (4.7). These stand here as they are now, but may still change.
- A decision changes the entry or the sentence, the text and the test values, and gives a new schema digest.
- The learning format (14). The numeric rule of a quantizer that rounds in the run: it is built by definitions from `cast@2` and is not registered here.
- Nodes that nobody reads are refused by the SDK when a design is finished. That is a rule for authors and no rule of this format. A record of another writer drops them after all checks.
- Timing fields, delivery of events, the test envelope of the private writer, dynamics and interactions of several models, and any claim that a converted model is as good as its source.
