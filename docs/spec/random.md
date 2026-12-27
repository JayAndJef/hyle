# Random numbers

The program `random` gives out numbers that nobody can guess. It is an ordinary program, offers the service `random`, and speaks protocol 19, version 1.

What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:** other sources than the processor, such as the times of keys, and keeping something for the next start.

## Where the numbers come from

**The processor has a generator of its own,** which measures noise in its circuits: the instructions `RDSEED` and `RDRAND`. Nearly all processors since 2015 have it. Every program can use them, but not every processor gets them right: some of AMD have returned the same number again and again after sleeping. So one program checks them for all others.

1. `random` checks with `CPUID` which of the two there are. It tries `RDSEED` first, and `RDRAND` if there is no `RDSEED` or if that is not good.
2. It takes 64 numbers with 64 bits each. The processor can say that it has none at the moment. Then `random` tries again, up to 1,000 times for each number.
3. The source is **good** if it has delivered all 64, no two are equal, and none is 0 or has all bits set. In real noise, two equal ones are so rare that nobody will ever see it.
4. The first state is the SHA-256 of these numbers and the counter of the processor.

**Without a good source, `random` writes the reason to the log and ends with the code 2.** Then `init` [leaves the network off](init.md#network-cards), and Unix programs [run without random numbers](unix.md#what-a-program-finds). That also goes for a later start after a crash. The counter never counts as a source of its own: an attacker could guess it.

For each request:

1. The answer is the SHA-256 of the byte 1 and the state.
2. The new state is the SHA-256 of the byte 2, the old state, four new numbers of the processor and its counter.

All inputs have a fixed length, and all numbers go in with the lowest byte first. So nobody can work out earlier or later answers from one answer. Somebody who learns the state cannot work out earlier ones. Each of the four numbers is asked for once. If the processor has none at the moment, or one that is 0, has all bits set or equals the one before, 0 goes in instead. The others still count. Even if all four are missing, the state is still secret, so the answers stay good.

## Operations

| Number | Label | Operation | Does |
|---|---|---|---|
| 0 | `0x13_0000` | `describe` | [The same for every protocol](protocol.md#operations-that-every-protocol-has) |
| 16 | `0x13_0010` | `draw` | Returns 32 random bytes |

There is no `buffer`, no operation waits, and the protocol has no errors of its own.

| `draw` | Word 1 | Word 2 | Word 3 | Word 4 |
|---|---|---|---|---|
| Request | 0 | 0 | 0 | 0 |
| Answer | 8 random bytes | 8 more | 8 more | 8 more |

Nobody else gets the same bytes. On [some processors of Intel](untrusted-programs.md), another program could see what the generator has delivered last. The answers stay secret even then, unless it sees all of the first 64 numbers. If a word of the request is not 0, the answer is `InvalidArgument` with 0.

**Who may use it:** whoever may connect to the name `random`. That is `net`, the shells, and the [Unix programs](unix.md) that a shell starts. Asking tells nobody anything about others.

## Example

| Step | Program | Request | Answer |
|---|---|---|---|
| 1 | 14, `net` | `draw()` | Four words |
| 2 | 14 | Uses word 1 as the start for the numbers of a new connection, and word 2 for its port | |
| 3 | 40, `cat` | `connect("random")` | `NotAllowed` |
