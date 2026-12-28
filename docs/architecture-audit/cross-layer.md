# Which fact survives the next operation?

Use the same input before and after a proposed simplification. Count the
operation removed and check the first observable difference it could cause.

| Fact | Reuse boundary | Counterexample |
| --- | --- | --- |
| X1 · Closed type or field coverage | Same application, placement and layout | [A04](a04.md): reversed initializers have one layout but two ordered effects. |
| X2 · Logical liveness | Not a physical root map or debugger policy | [A03](a03.md): a call-only reference and a Watch-only local have different retention. |
| X3 · Bounded solver scratch | Not a bound on retained output or link work | [A06](a06.md): one changing word versus distinct dense sets. |
| X4 · Selected slot and body | One uninterrupted adoption | [A08](a08.md): return to an old frame, then make a current ordinary call. Stack headroom can change even without publication. |
| X5 · Host retention | Same root and capture, not the next suspension | [A09](a09.md): overlapping graphs may have different active loans. |
| X6 · Dense batch index | Only this candidate, not a permanent address | [A10](a10.md): recycle a slot before publishing compiled output. |
| X7 · Input bound | Only the checked resource and operation | [A11](a11.md): source width versus physical bank capacity; [A12](a12.md): capacity versus occupancy. |

An independent decoder, a changed product and a new recipient are new
inputs. Optional optimization can decline before entry. Mandatory checks
must diagnose failure; a debug assertion cannot replace them.
