# The example server

The example server adds numbers and remembers some. It exists to show how a server works, and to be copied. It speaks protocol 3, version 1.

This page lists its requests. What holds for all servers is in [The protocol for servers](protocol.md): labels, errors, names, and who is asking. The module `example` of the crate `protocol` holds the same numbers.

**Not done:** no request of this protocol uses the buffer, a capability or a signal. The server keeps its numbers in memory, so they are gone when it ends.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0x3_0000` | [`describe`](#describe) | Says which version the server speaks |
| 16 | `0x3_0010` | [`add`](#add) | Adds two numbers |
| 17 | `0x3_0011` | [`remember`](#remember) | Keeps a number under a name |
| 18 | `0x3_0012` | [`recall`](#recall) | Returns the number under a name |

Every other operation is an `UnknownOperation`, also 1, `buffer`. No operation waits.

## Errors

Besides the [errors that all servers share](protocol.md#errors), the protocol has one of its own:

| Number | Error | Meaning |
|---|---|---|
| 100 | `SumTooLarge` | The sum does not fit into 64 bits |

Every operation can fail with `InvalidArgument` and 0 in word 1, if a word that it does not use is not 0. The sections below list only the other errors, in the order in which they count.

## describe

`describe()` is [the same for every protocol](protocol.md#operations-that-every-protocol-has).

| | Label | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|---|
| Request | `0x3_0000` | 0 | 0 | 0 | 0 |
| Answer | 0 | 3, the protocol | 1, the version | 0 | 0 |

It has no other errors.

## add

`add(left, right)` returns the sum of two numbers of 64 bits.

| | Label | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|---|
| Request | `0x3_0010` | `left` | `right` | 0 | 0 |
| Answer | 0 | The sum | 0 | 0 | 0 |

Errors: the sum is 2^64 or more (`SumTooLarge`).

**Example:** `add(20, 22)` has the words 20, 22, 0 and 0. The answer has the label 0 and the words 42, 0, 0 and 0. For `add(0xffff_ffff_ffff_ffff, 1)`, the label of the answer is 100 and all words are 0.

## remember

`remember(name, number)` keeps a number under a [name](protocol.md#text). If the name has a number already, the new one replaces it.

Each program has names of its own. The server tells programs apart by the badge, so no program can read or replace the numbers of another one. It forgets the numbers of a program when that program ends.

| | Label | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|---|
| Request | `0x3_0011` | `name`, characters 1 to 8 | Characters 9 to 16 | Characters 17 to 24 | `number` |
| Answer | 0 | 0 | 0 | 0 | 0 |

Errors, in order:

1. `name` is not a valid name: `InvalidArgument` with 1 in word 1.
2. The name is new, and the server cannot keep another number: `LimitReached`.
3. The program has ended already: `Gone`.

**Example:** `remember("answer", 42)` has the words `0x7265_7773_6e61`, 0, 0 and 42. The answer has the label 0, and all words are 0.

## recall

`recall(name)` returns the number that this program has given to a name.

| | Label | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|---|
| Request | `0x3_0012` | `name`, characters 1 to 8 | Characters 9 to 16 | Characters 17 to 24 | 0 |
| Answer | 0 | The number | 0 | 0 | 0 |

Errors, in order:

1. `name` is not a valid name: `InvalidArgument` with 1 in word 1.
2. This program has given no number to the name: `NotFound`.

**Example:** `recall("answer")` has the words `0x7265_7773_6e61`, 0, 0 and 0. After the `remember` above, the answer has the label 0 and the words 42, 0, 0 and 0.

## Example: two programs and one name

Programs 12 and 13 use the same name. The server sees the badges 12 and 13.

| Step | Program | Request | Answer | The server keeps |
|---|---|---|---|---|
| 1 | 12 | `remember("answer", 42)` | Success | 12, `answer`: 42 |
| 2 | 13 | `recall("answer")` | `NotFound` | The same |
| 3 | 13 | `remember("answer", 7)` | Success | 12, `answer`: 42. 13, `answer`: 7 |
| 4 | 12 | `remember("answer", 43)` | Success | 12, `answer`: 43. 13, `answer`: 7 |
| 5 | 12 | `recall("answer")` | 43 | The same |
| 6 | 12 | `recall("two words")` | `InvalidArgument`, word 1 is 1 | The same |
