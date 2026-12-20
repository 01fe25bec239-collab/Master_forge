# Operation inventory

| File | What |
|---|---|
| `v1.toml` | the 40 operations with their exact meaning. Frozen |
| `golden-v1.txt` | 430 inputs with their exact answers. Frozen |

The answers were calculated by two separate methods, exact fractions and a
second program with other algorithms. Both agree on every bit. The registry
and the reference are each compared with these files, never with each other.

## Reading `golden-v1.txt`

ASCII, LF line ends, one space between fields, no blank lines. First `golden 1`
and one line `op NAME yes` or `op NAME no` for each operation in inventory
order. `no` means that the reference answers `Unsupported`. Then the cases:

```
# the reason, or the exact result
case OP NAME word U32
in TYPE VALUES...
out TYPE VALUES...
end
```

An error has one line `err NAME` in place of all outputs. A case name is unique
within its operation. The setting word is decimal, the second word is zero.
Slots and indices start at zero. A setting is checked before the operands.

A type is a lowercase element name and the shape, `f64[]` or `f32[2,3]`.
Elements stand in row-major order, and an empty tensor ends after its type.
Integers are decimal, booleans 0 or 1. Every float is the 16 hexadecimal digits
of its binary64 bits, because the reference holds all floats as f64. The answer
`7ff8000000000000` stands for any NaN. The two zeros are different. The output
type also gives the requested shape or element type, for example for `reshape`,
`broadcast`, `convert` and `const`.

## Cases with a program

Between the inputs and the answer a case can define regions. Start at `main`.

```
region NAME
node RESULT[,RESULT...] OP WORD [OPERAND ...] -> TYPE [TYPE ...] [ATTR ...]
return RESULT [RESULT ...]
```

- `input` and `weight` read the `in` line with the number of their word.
  `state_in` reads line zero. `state_out` gives the new state. `param` reads an
  argument by its position.
- `@name` names a region. `call` passes its operands. `cond` takes the first
  region if its condition is true, else the second, and passes the other
  operands.
- `while` names the test, then the body. `bound=N` limits the runs of the body.
  The test comes before each run, also at the limit.
- `scan` passes the carry, one slice of the leading axis and the extra
  arguments. The body returns the new carry and one output slice. `reverse`
  goes from right to left and keeps each output at the index of its input.
- `axes=0,0` is the list of axes before it is packed into the word. The list is
  checked first.
- A tuple in the result is written as its parts, left to right.
