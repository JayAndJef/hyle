# Random numbers

The program `random` gives out numbers that nobody can guess. It is an ordinary program, offers the service `random`, and speaks protocol 19, version 1.

What holds for all servers is in [The protocol for servers](protocol.md).

**Not done:** other sources than the processor, such as the times of keys, and keeping something for the next start.

## Where the numbers come from

**The processor has a generator of its own,** which measures noise in its circuits: the instructions `RDSEED` and `RDRAND`. Nearly all processors since 2015 have it. Every program can use them, but not every processor gets them right: some of AMD have returned the same number again and again after sleeping. So one program checks them for all others.

1. `random` checks with `CPUID` which of the two there are. It prefers `RDSEED`.
2. It takes 64 numbers with 64 bits each. The processor can say that it has none at the moment. Then `random` tries again, up to 1,000 times for each number.
3. The source is **good** if it has delivered all 64, no two are equal, and none is 0 or has all bits set. In real noise, two equal ones are so rare that nobody will ever see it.
4. The first state is the SHA-256 of these numbers, the time from [`clock`](clock.md) and [the counter of the processor](process-server.md#clock_rate).

**Without a good source, `random` writes the reason to the log and ends with the code 2.** Then `init` [leaves the network off](init.md#network-cards). The times and counters go in as well, but never count as a source of their own: an attacker could guess them.

For each request:

1. The answer is the SHA-256 of the byte 1 and the state.
2. The new state is the SHA-256 of the byte 2, the old state, four new numbers of the processor and its counter.

So nobody can work out earlier or later answers from one answer. Somebody who learns the state cannot work out earlier ones. If the processor has no new number at the moment, or one that is 0, has all bits set or equals the one before, the counter alone goes in. The state is still secret then, so the answers stay good.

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

Nobody else gets the same bytes. If a word of the request is not 0, the answer is `InvalidArgument` with 0.

**Who may use it:** whoever may connect to the name `random`. Today that is `net` alone. Asking tells nobody anything about others, so later every program can have it.

## Example

| Step | Program | Request | Answer |
|---|---|---|---|
| 1 | 14, `net` | `draw()` | Four words |
| 2 | 14 | Takes the first number of a new TCP connection from word 1, and its port from word 2 | |
| 3 | 40, `cat` | `connect("random")` | `NotAllowed` |
