# Holds the trace cases to the format: `specs/check.sh` runs this on each file of
# `trace/cases/`, and fails on any line it prints. It writes every record and
# header a second time, from docs' `comline.trace@1` page alone, and compares:
#
#   - `records` and `headers`: an exact case's bytes are its input written;
#   - `files`: when no record is of an unknown kind and nothing is cut, the bytes
#     are the header and the records written;
#   - `writes`: where the ring ends up is what its records' lengths come to;
#   - every kind of record and every error code has an exact case.
#
# What the readers' results are is held by an implementation, not here.

# Numbers are decimal strings past 2^53, so 64-bit ones are divided by hand.
def hexbyte: "0123456789abcdef" as $d | $d[(. / 16 | floor):(. / 16 | floor) + 1] + $d[. % 16:. % 16 + 1];
def small($n): [limit($n; recurse(. / 256 | floor)) % 256 | hexbyte] | join("");
def by256: # a decimal string: its quotient and remainder
  reduce (explode[] | . - 48) as $d ({q: "", r: 0};
    (.r * 10 + $d) as $v | .q += ($v / 256 | floor | tostring) | .r = $v % 256)
  | .q |= (sub("^0+"; "") | if . == "" then "0" else . end);
def u64: if . == null then "0" else . end
  | reduce range(8) as $_ ({s: ., out: ""}; (.s | by256) as $x | .out += ($x.r | hexbyte) | .s = $x.q) | .out;
def u8: small(1);
def u16: small(2);
def u32: small(4);
def i32: (if . < 0 then . + 4294967296 else . end) | u32;
def zeros($n): "00" * $n // "";
def text: [@base64 | @base64d | explode[]
  | if . < 128 then . else error("only ASCII texts are written here") end | hexbyte] | join("");
def padded: . + zeros((8 - (length / 2 % 8)) % 8);
def code($names): . as $x | $names | index($x) // error("no code for \($x)") | . + 1;

def reasons: ["malformed", "handshake_version", "exchange_mismatch", "package_mismatch", "wire_mismatch",
  "line_mismatch", "same_version_differs", "newer_consumer", "unknown_protocol"];
def codes: ["transport", "encode", "decode", "envelope", "timeout", "unknown_call", "remote", "provider", "handshake",
  "frame_too_large", "busy", "buffer_too_small", "bound_exceeded", "refused", "unavailable", "peer_refused"];
def value_causes: ["truncated", "malformed", "type", "missing", "unknown", "utf8", "trailing_bytes", "unsupported", "other"];
def err:
  (.code | code(codes) | u8) + (
    if .code == "transport" then (.cause | code(["closed", "shut", "refused", "reset", "io"]) | u8) + (.op | code(["connect", "send", "recv"]) | u16)
    elif .code == "encode" or .code == "decode" then (.cause | code(value_causes) | u8) + "0000"
    elif .code == "remote" then "00" + (.id | u16)
    elif .code == "handshake" then (.cause | code(["schema", "wire_format", "envelope", "mismatch", "malformed", "parameters", "other"]) | u8) + "0000"
    elif .code == "bound_exceeded" then (.measure | code(["chars", "items", "depth"]) | u8) + "0000"
    elif .code == "refused" then (.reason | code(reasons) | u8) + (.side | code(["initiator", "responder"]) - 1 | u16)
    elif .code == "unavailable" then (.cause | code(["peer_lacks", "not_listed", "refused"]) | u8)
      + (if .cause == "refused" then .reason | code(reasons) else 0 end | u16)
    else "000000" end);

def kinds: {clock: 1, connection: 2, link: 3, lost: 4, handshake_done: 16, handshake_failed: 17, frame: 18,
  transport_failed: 19, closed: 20, encoding: 21, call_sent: 22, reply_received: 23, call_failed: 24, call_abandoned: 25,
  request_received: 26, handled: 27, recovered: 28, stale_reply: 29, frame_refused: 30, cut_off: 31, ended: 32,
  socket_read: 64, socket_written: 65, handler_started: 66, handler_done: 67};
def outcomes: ["none", "ok", "err", "fault"];
def recoveries: ["params_refused", "handler_failed", "handler_panicked", "unknown_call", "reply_too_large", "nested_too_deep", "too_many_unanswered"];
def bit($n): if . then $n else 0 end;
def version: (.major | u32) + (.minor | u32) + (.patch | u32);

# A record's detail, code and fields.
def parts:
  if .kind == "clock" then [0, 0, (.unix | u64)]
  elif .kind == "connection" then
    (.package.version.pre // "") as $pre
    | [(.package != null | bit(1)), 0,
       (.ir_hash | u64) + (.package.id // zeros(16)) + (.package.version // {major: 0, minor: 0, patch: 0} | version) + (.capabilities | u32)
       + ([.handshake, .format, .envelope, $pre] | (map(length | u16) | add) + (map(text) | add))]
  elif .kind == "link" then
    if .by == "address" then [1, 18, ([.local, .peer] | map(.ip + (.port | u16)) | add)]
    elif .by == "process" then [2, 4, (.local | u32) + (.peer | u32)]
    else [3, (.id | length / 2), .id] end
  elif .kind == "lost" or .kind == "socket_read" or .kind == "socket_written" then [0, 0, (.len | u64)]
  elif .kind == "handshake_done" then
    if .agreed == null then [0, 0, zeros(16)] else .agreed
      | (.peer_version.pre // "") as $pre
      | [1, 0, (.peer_version | version) + ($pre | length | u16) + (.protocols | length | u16)
         + ([.protocols[] | (.number | u16) + (.state | code(["accepted", "lacks_functions", "refused"]) - 1 | u8)
             + (if .reason then .reason | code(reasons) else 0 end | u8)] | add // "") + ($pre | text)] end
  elif .kind == "handshake_failed" or .kind == "frame_refused" or .kind == "cut_off" then [0, 0, (.error | err) + zeros(4)]
  elif .kind == "frame" then [(.direction == "received" | bit(1)), .layer, (.len | u32) + (.bytes | length / 2 | u32) + .bytes]
  elif .kind == "transport_failed" then [(.os_error != null | bit(1)), .layer, (.error | err) + (.os_error // 0 | i32)]
  elif .kind == "call_sent" then [(.protocol != null | bit(1)) + (.one_way | bit(2)), .protocol // 0, (.request | u64) + (.function | u16) + "0000" + (.len | u32)]
  elif .kind == "reply_received" or .kind == "handled" then [(.outcome.kind | code(outcomes) - 1), .outcome.id // 0, (.request | u64)]
  elif .kind == "call_failed" then [(.request != null | bit(1)), 0, (.request // "0" | u64) + (.error | err) + zeros(4)]
  elif .kind == "request_received" then [(.protocol != null | bit(1)) + (.function != null | bit(2)), .protocol // 0, (.request | u64) + (.function // 0 | u16) + zeros(6)]
  elif .kind == "recovered" then [(.recovery | code(recoveries)), 0, (.request | u64) + (if .error then .error | err else zeros(4) end) + (.len // 0 | u32)]
  elif .kind == "call_abandoned" or .kind == "handler_started" or .kind == "handler_done" then [0, 0, (.request | u64)]
  else [0, 0, ""] end;

def written:
  (kinds[.kind] // error("no kind \(.kind)")) as $kind | parts as [$detail, $code, $fields] | ($fields | padded) as $body
  | (24 + ($body | length / 2) | u32) + ($kind | u8) + ($detail | u8) + ($code | u16) + (.time | u64)
    + (if .connection == null then "ff" * 8 else .connection | u64 end) + $body;

def header:
  (.program // "") as $program
  | (.runtime.name + .runtime.version + $program | text | padded) as $texts
  | "434f545241434501" + (72 + ($texts | length / 2) | u32) + ((.region | bit(1)) + (.payloads | bit(2)) | u32) + (.process | u32)
    + (.clock | code(["none", "monotonic", "cpu", "simulated"]) - 1 | u8) + zeros(3) + .clock_id
    + (.ticks_per_second | u64) + (.started | u64) + (.started_unix | u64)
    + (.runtime.name | length | u16) + (.runtime.version | length | u16) + ($program | length | u16) + zeros(2) + $texts;

def exact: (.expect // "exact") == "exact";
def compare($bytes): select(.bytes != $bytes) | "\(.id): its bytes aren't what it writes: \($bytes)";

if .group == "records" then
  (.cases[] | select(.record and exact) | compare(.record | written)),
  ([.cases[] | select(.record and exact).record.kind] as $seen | kinds | keys[] | select(IN($seen[]) | not) | "records: no exact case of `\(.)`"),
  ([.cases[] | select(.record and exact).record.error?.code?] as $seen | codes[] | select(IN($seen[]) | not) | "records: no exact case of the error `\(.)`")
elif .group == "headers" then
  .cases[] | select(.header and exact) | compare(.header | header)
elif .group == "files" then
  .cases[] | select(.result.cut or any(.result.records[]; .kind == "unknown") | not)
  | ((.result.header | header) + ([.result.records[] | written] | add // "")) as $bytes
  | compare($bytes)
elif .group == "writes" then
  .cases[] | . as $case
  | ([.append[] | (.record | written | length / 2) as $n | select($n <= $case.size) | $n * .times] | add // 0) as $added
  | select((.initial.written // "0" | tonumber) + $added != (.result.written | tonumber)) | "\(.id): `written` isn't what its records come to"
else empty end
