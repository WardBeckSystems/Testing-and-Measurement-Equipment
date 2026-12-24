# The instrument API (Application Programming Interface): the contract the host, the containers and the face share

The host (`127.0.0.1:8791`) passes these on to the instrument's container, which listens on port 8791 inside and is
published on the loopback at `8801 + its place` in `scope spectrum multimeter function signal supply load impedance
logic counter audio network` (scope 8801 … network 8812). Inside the container the same paths have no
`/api/lab/instruments/<id>` in front (`/state`, `/address`, `/set`).

| Request | Body | Answer |
|---|---|---|
| `GET /api/lab/instruments/<id>` | | `{"id","model","address","connected","identity","error","controls":[{"id","label","kind":"choice"\|"number"\|"action","choices":[..],"minimum","maximum","unit"}],"readings":[{"id","label","unit","value"}]}` |
| `POST …/<id>/address` | `{"address":"tcp:host:port"\|"usb:/dev/usbtmc0"\|"gpib:0:22"}` | the same as `GET` |
| `POST …/<id>/set` | `{"control":"<id>","value":<word or number, absent for an action>}` | the same as `GET` |

- `POST` carries the header `X-Lab-Manager: 1`, with the host's origin and loopback rules.
- A value that is not one the control offers is refused (400); request text never reaches the instrument.
- `identity` is the answer to `*IDN?`. `value` is `null` until read.
- The container's first address is its `INSTRUMENT_ADDRESS`.
