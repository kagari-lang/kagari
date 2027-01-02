package kagari

import "testing"

func TestABI(t *testing.T) {
	if v := ABIVersion(); v != HeaderVersion {
		t.Fatalf("header %d, library %d", HeaderVersion, v)
	}
	t.Logf("capabilities: %#x", Capabilities())
}
