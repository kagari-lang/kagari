local read_values = {1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16}
local write_values = {0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0}
local native_step = host_step

local function numeric_control()
    local state, sum, i = 1, 0, 0
    while i ~= 5000 do
        state = (state * 3 + 7) % 251
        sum = sum + state
        i = i + 1
    end
    return sum
end

local function numeric_casts()
    local state, sum, i = 1, 0, 0
    while i ~= 5000 do
        state = (state * 3 + 7) % 251
        -- Lua integers have no byte type; masking has the same round-trip value.
        local byte = state & 255
        sum = sum + byte
        i = i + 1
    end
    return sum
end

local function numeric_bits()
    local state, sum, i = 1, 0, 0
    while i ~= 5000 do
        state = (state * 3 + 7) % 251
        sum = sum + (state ~ (state >> 3))
        i = i + 1
    end
    return sum
end

local function array_control()
    local i, sum = 0, 0
    while i < 5000 do
        local index = i % 16 + 1
        sum = sum + (i + index)
        i = i + 1
    end
    return sum
end

local function array_read()
    local memory = read_values
    local i, sum = 0, 0
    while i < 5000 do
        local index = i % 16 + 1
        sum = sum + (i + memory[index])
        i = i + 1
    end
    return sum
end

local function array_write_read()
    local memory = write_values
    local i, sum = 0, 0
    while i < 5000 do
        local index = i % 16 + 1
        memory[index] = i
        sum = sum + (i + memory[index])
        i = i + 1
    end
    return sum
end

local function step(state)
    return (state * 3 + 7) % 251
end

local function call_inline()
    local state, sum, i = 1, 0, 0
    while i < 5000 do
        state = (state * 3 + 7) % 251
        sum = sum + state
        i = i + 1
    end
    return sum
end

local function call_script()
    local next = step
    local state, sum, i = 1, 0, 0
    while i < 5000 do
        state = next(state)
        sum = sum + state
        i = i + 1
    end
    return sum
end

local function call_closure()
    local next = function(state)
        return (state * 3 + 7) % 251
    end
    local state, sum, i = 1, 0, 0
    while i < 5000 do
        state = next(state)
        sum = sum + state
        i = i + 1
    end
    return sum
end

local function call_host()
    local next = native_step
    local state, sum, i = 1, 0, 0
    while i < 5000 do
        state = next(state)
        sum = sum + state
        i = i + 1
    end
    return sum
end

local function string_identity(text)
    return text
end

local function ref_inline()
    local sum, i = 0, 0
    while i < 5000 do
        local text
        if i % 2 == 0 then
            text = 'abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ'
        else
            text = '0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ-extra'
        end
        sum = sum + #text
        i = i + 1
    end
    return sum
end

local function ref_script()
    local identity = string_identity
    local sum, i = 0, 0
    while i < 5000 do
        local text
        if i % 2 == 0 then
            text = 'abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ'
        else
            text = '0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ-extra'
        end
        local result = identity(text)
        sum = sum + #result
        i = i + 1
    end
    return sum
end

return {
    numeric_control = numeric_control,
    numeric_casts = numeric_casts,
    numeric_bits = numeric_bits,
    array_control = array_control,
    array_read = array_read,
    array_write_read = array_write_read,
    call_inline = call_inline,
    call_script = call_script,
    call_closure = call_closure,
    call_host = call_host,
    ref_inline = ref_inline,
    ref_script = ref_script,
}
