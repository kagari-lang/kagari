local function score_string_eq(left, right)
    local i, score = 0, 0
    while i < __N__ do
        score = score + (left == right and 1 or -1)
        i = i + 1
    end
    return score
end

local function string_eq_equal_length()
    return score_string_eq(
        'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789a',
        'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789b'
    )
end

local function string_eq_different_length()
    return score_string_eq(
        'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789a',
        'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789'
    )
end

local function string_eq_equal_distinct()
    local text = 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789a'
    local longer = 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789a!'
    local copy = string.sub(longer, 1, #text)
    return score_string_eq(text, copy)
end

local function string_eq_same_ref()
    local text = 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789a'
    return score_string_eq(text, text)
end

local function string_concat()
    local left = 'abcdefghijklmnopqrstuvwxyz'
    local alternate = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789'
    local middle = '0123456789abcdefghij'
    local i, sum = 0, 0
    while i < __N__ do
        local joined = left .. middle .. left
        sum = sum + #joined
        left, alternate = alternate, left
        i = i + 1
    end
    return sum
end

local function read_struct(value)
    return value.payload
end

local function read_enum(value)
    if value.tag == 1 then
        return value.payload
    end
    return 0
end

local function alloc_short_lived_struct()
    local i, state = 0, 0
    while i < __N__ do
        state = read_struct({payload = state + 1})
        i = i + 1
    end
    return state
end

local function alloc_struct_reuse_control()
    local value = {payload = 0}
    local i, state = 0, 0
    while i < __N__ do
        value.payload = state + 1
        state = read_struct(value)
        i = i + 1
    end
    return state
end

local function alloc_short_lived_enum()
    local i, state = 0, 0
    while i < __N__ do
        state = read_enum({tag = 1, payload = state + 1})
        i = i + 1
    end
    return state
end

local function float_f64_loop()
    local i, state = 0, 2.0
    while i < __N__ do
        state = state * -1.0 + 9.0
        i = i + 1
    end
    return math.tointeger(state)
end

return {
    string_eq_equal_length = string_eq_equal_length,
    string_eq_different_length = string_eq_different_length,
    string_eq_equal_distinct = string_eq_equal_distinct,
    string_eq_same_ref = string_eq_same_ref,
    string_concat = string_concat,
    alloc_short_lived_struct = alloc_short_lived_struct,
    alloc_struct_reuse_control = alloc_struct_reuse_control,
    alloc_short_lived_enum = alloc_short_lived_enum,
    float_f64_loop = float_f64_loop,
}
