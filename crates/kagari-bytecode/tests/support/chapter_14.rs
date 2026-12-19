/// Read the hand-authored package from chapter 14. Its bytes are independent of
/// any encoder, assembler and source compiler.
pub(crate) fn standalone() -> Vec<u8> {
    let doc = include_str!("../../../../docs/spec/bytecode/conformance.md");
    let dump = doc
        .split_once("```text\n")
        .unwrap()
        .1
        .split_once("```")
        .unwrap()
        .0;
    let mut bytes = Vec::new();
    for line in dump.lines() {
        let (offset, row) = line.split_once(' ').unwrap();
        assert_eq!(bytes.len(), usize::from_str_radix(offset, 16).unwrap());
        bytes.extend(
            row.split_ascii_whitespace()
                .map(|s| u8::from_str_radix(s, 16).unwrap()),
        );
    }
    assert_eq!(bytes.len(), 162);
    bytes
}
