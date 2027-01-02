package dev.kagari;

/** Native diagnostics are copied before releasing the owned KagariError. */
public final class KagariException extends RuntimeException {
    public enum Kind {
        INVALID_ARGUMENT(C.ERR_INVALID_ARGUMENT), INVALID_STATE(C.ERR_INVALID_STATE), CONFIG(C.ERR_CONFIG),
        COMPILE(C.ERR_COMPILE), VERIFY(C.ERR_VERIFY), LINK(C.ERR_LINK), BIND(C.ERR_BIND),
        RELOAD_CONFLICT(C.ERR_RELOAD_CONFLICT), RUNTIME_FAULT(C.ERR_RUNTIME_FAULT), CANCELLED(C.ERR_CANCELLED),
        HOST_CALLBACK(C.ERR_HOST_CALLBACK), UNSUPPORTED(C.ERR_UNSUPPORTED), PANIC(C.ERR_PANIC);

        public final int status;
        Kind(int status) { this.status = status; }

        static Kind of(int status) {
            for (var kind : values()) if (kind.status == status) return kind;
            throw new LinkageError("Unknown Kagari status " + status);
        }
    }

    public final Kind kind;
    public final String code, location, conversionStage, backtrace;

    KagariException(Kind kind, String message, String code, String location, String stage, String backtrace) {
        super(message);
        this.kind = kind;
        this.code = code;
        this.location = location;
        this.conversionStage = stage;
        this.backtrace = backtrace;
    }

    KagariException(Kind kind, String message) { this(kind, message, "", "", "", ""); }

    static KagariException state(String message) { return new KagariException(Kind.INVALID_STATE, message); }

    static KagariException argument(String message) { return new KagariException(Kind.INVALID_ARGUMENT, message); }
}
