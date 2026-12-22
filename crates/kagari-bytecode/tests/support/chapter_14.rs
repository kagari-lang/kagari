/// Read the hand-authored package from chapter 14. Its bytes are independent of
/// any encoder, assembler and source compiler.
pub(crate) fn standalone() -> Vec<u8> {
    let doc = include_str!("../../../../docs/spec/bytecode/conformance.md");
    let (_, package) = doc.split_once("## A complete standalone package").unwrap();
    let mut lines = package.lines();
    assert_eq!(lines.find(|line| *line == "```text"), Some("```text"));
    let mut bytes = Vec::new();
    for line in lines.take_while(|line| *line != "```") {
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
