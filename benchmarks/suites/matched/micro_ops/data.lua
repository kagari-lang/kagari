local N = __N__

local function array_i32_rw()
    local values = {
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    }
    local i, n = 0, N
    while i < n do
        local index = (i & 255) + 1
        values[index] = values[index] + 1
        i = i + 1
    end
    return values[1] + 2 * values[128] + 4 * values[256]
end

local function array_ref_rw()
    local first = {value = 1}
    local second = {value = 2}
    local values = {first, second, first, second, first, second, first, second}
    local carry = {value = 3}
    local i, n = 0, N
    while i < n do
        local index = (i & 7) + 1
        local old = values[index]
        values[index] = carry
        carry = old
        i = i + 1
    end
    return values[1].value + 2 * values[8].value + 4 * carry.value
end

local function struct_field_flat_rw()
    local state = {left = 1, right = 2}
    local i, n = 0, N
    while i < n do
        local left = state.left
        local right = state.right
        state.left = right
        state.right = left + 1
        i = i + 1
    end
    return state.left + 2 * state.right
end

local function struct_field_rw()
    local wrapper = {state = {left = 1, right = 2}}
    local i, n = 0, N
    while i < n do
        local state = wrapper.state
        local left = state.left
        local right = state.right
        state.left = right
        state.right = left + 1
        i = i + 1
    end
    local state = wrapper.state
    return state.left + 2 * state.right
end

local function payload_score(payload)
    if payload.tag == 0 then
        return payload.payload
    end
    return payload.payload.value
end

local function enum_match()
    local scalar = {tag = 0, payload = 2}
    local reference = {tag = 1, payload = {value = 3}}
    local i, n, sum = 0, N, 0
    while i < n do
        local payload
        if (i & 1) == 0 then
            payload = scalar
        else
            payload = reference
        end
        sum = sum + payload_score(payload)
        i = i + 1
    end
    return sum
end

local function enum_construct_match()
    local cell = {value = 3}
    local i, n, sum = 0, N, 0
    while i < n do
        local payload
        if (i & 1) == 0 then
            payload = {tag = 0, payload = 2}
        else
            payload = {tag = 1, payload = cell}
        end
        sum = sum + payload_score(payload)
        i = i + 1
    end
    return sum
end

local function option_source(pass)
    if pass then
        return true, 2
    end
    return false, nil
end

local function option_step(pass)
    local ok, value = option_source(pass)
    if not ok then
        return false, nil
    end
    return true, value + 1
end

local function option_chain()
    local i, n, sum = 0, N, 0
    while i < n do
        local ok, value = option_step((i & 1) == 0)
        if ok then
            sum = sum + value
        end
        i = i + 1
    end
    return sum
end

local function result_source(pass)
    if pass then
        return true, 2
    end
    return false, 7
end

local function result_step(pass)
    local ok, value = result_source(pass)
    if not ok then
        return false, value
    end
    return true, value + 1
end

local function result_chain()
    local i, n, sum = 0, N, 0
    while i < n do
        local ok, value = result_step((i & 1) == 0)
        if ok then
            sum = sum + value
        else
            sum = sum - value
        end
        i = i + 1
    end
    return sum
end

local function sample_delta(sample, state)
    local previous = state.value
    state.value = sample
    if sample < previous then
        return previous - sample
    end
    return sample - previous
end

local function delta_call()
    local state = {value = 0}
    local i, sum = 0, 0
    while i < N do
        sum = sum + sample_delta((i & 255) - 128, state)
        i = i + 1
    end
    return sum + state.value
end

local function pair_delta(input, state)
    local sample = input.value
    local previous = state.value
    state.value = sample
    if sample < previous then
        return previous - sample
    end
    return sample - previous
end

local function delta_pair()
    local state, staging = {value = 0}, {value = 0}
    local i, sum = 0, 0
    while i < N do
        local input = (i & 7) == 2 and state or staging
        input.value = (i & 255) - 128
        sum = sum + pair_delta(input, state)
        i = i + 1
    end
    return sum + state.value
end

return {
    delta_call = delta_call,
    delta_pair = delta_pair,
    array_i32_rw = array_i32_rw,
    array_ref_rw = array_ref_rw,
    struct_field_flat_rw = struct_field_flat_rw,
    struct_field_rw = struct_field_rw,
    enum_match = enum_match,
    enum_construct_match = enum_construct_match,
    option_chain = option_chain,
    result_chain = result_chain,
}
