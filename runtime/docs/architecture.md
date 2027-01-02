# Runtime architecture

How `comline-runtime` (`runtime/core`) is put together. The diagrams are
Mermaid, which GitHub renders in place.

## Layers

A call goes through four independent axes, each a trait with its own
implementations. Generated code picks one of each, as the schema declares.

```mermaid
flowchart TB
    gen["Generated code<br/>stubs and Dispatch impls"]

    subgraph drivers["Drivers"]
        direction LR
        lockstep["Client / Server<br/>lockstep: one asks, one answers"]
        conn["Connection<br/>blocking, calls both ways"]
        aconn["AsyncConnection<br/>any executor, calls both ways"]
    end

    state["connection::State<br/>sans-IO: request ids, waiting calls,<br/>frame to Event"]

    subgraph axes["Axes"]
        direction LR
        hs["Handshake<br/>comline.handshake@1, comline.handshake@2, none"]
        envelope["Envelope / ConnectionEnvelope<br/>comline.call@1/@2/@3, jsonrpc@1"]
        format["WireFormat<br/>comline.packed@1, json@1, msgpack@1"]
    end

    transport["Transport / AsyncTransport<br/>in-memory, TCP, any byte stream"]

    gen --> drivers
    conn --> state
    aconn --> state
    drivers --> hs
    drivers --> envelope
    envelope --> format
    drivers --> transport
```

- **`WireFormat`** (`contract`, implementations in `format`) serialises a
  call's parts: params, results, errors. `comline.packed@1` needs neither `std` nor
  `alloc`.
- **Envelope** wraps the parts into a frame. `Envelope` is the lockstep shape
  that `Client` and `Server` use. `ConnectionEnvelope` frames say whether
  they are a request or a reply, so either end can call: `comline.call@2`,
  `comline.call@3`, and `jsonrpc@1` (which names only its method).
- **`Transport`** moves whole frames: `transport::{InMemory, Tcp}`, and with
  `async`, `AsyncTransport` (`AsyncInMemory`, `transport::tokio::Tcp`). Each `Tcp`
  is a `Framed` over a `TcpStream`, which takes any other byte stream too, such as
  a Unix socket.
- **`Handshake`** runs once when a connection opens: `comline.handshake@1` (the same
  IR on both ends), `comline.handshake@2` (compatibility by lines and shape hashes,
  `handshake::v2`), or `none`.
- **`connection::State`** is what both connection drivers share. It does
  no I/O: it encodes requests and replies, and turns a received frame into
  an `Event` (`Request`, `Reply` or `Stale`). The C ABI
  (`comline-runtime-ffi`) is built on it too.
- **`Observer`** (`observe`) isn't an axis: it's told what a handshake
  and a driver, blocking or async, do, step by step, and can't change it. In a
  release build the default compiles away, as `()` does. In a debug build it prints
  failures that nothing else tells the program of, and records if `COMLINE_TRACE`
  says so (`FromEnv`).

## One call over a connection

```mermaid
sequenceDiagram
    autonumber
    participant App as Caller
    participant A as Connection (A)
    participant SA as State (A)
    participant T as Transport
    participant SB as State (B)
    participant B as Connection (B)
    participant D as Dispatch (B)

    Note over A,B: connect / accept: the Handshake runs first
    App->>A: call(protocol, call, params)
    A->>SA: encode_request: ConnectionEnvelope + WireFormat
    SA-->>A: frame, request id now waiting
    A->>T: send(frame)
    T->>B: recv
    B->>SB: receive(frame)
    SB-->>B: Event::Request
    B->>D: dispatch(call, params)
    D-->>B: Reply (ok, err or fault)
    B->>SB: encode_reply
    B->>T: send(reply)
    T->>A: recv
    A->>SA: receive(reply)
    SA-->>A: Event::Reply (or Stale after abandon)
    A-->>App: Outcome, decoded by the stub
```

While A waits for its reply, it keeps serving B's requests, so calls nest:
a handler can call back the peer that called it.

## Features

```mermaid
flowchart LR
    none["no default features<br/>contract, comline.packed@1"] --> alloc["alloc<br/>Client, Server, Connection,<br/>handshakes, validation"]
    alloc --> jsonrpc["jsonrpc<br/>jsonrpc@1 envelope"]
    jsonrpc --> std["std (default)<br/>json@1, msgpack@1,<br/>in-memory and TCP transports"]
    std --> async["async<br/>AsyncConnection, AsyncTransport"]
    async --> tokio["tokio<br/>transport::tokio"]
```
