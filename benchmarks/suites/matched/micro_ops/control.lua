local function switch_dispatch()
    local i, sum = 0, 0
    while i < __N__ do
        local selector = i & 7
        local value
        if selector == 0 then
            value = 7
        elseif selector == 1 then
            value = 19
        elseif selector == 2 then
            value = 3
        elseif selector == 3 then
            value = 29
        elseif selector == 4 then
            value = 11
        elseif selector == 5 then
            value = 23
        elseif selector == 6 then
            value = 5
        elseif selector == 7 then
            value = 17
        else
            value = 0
        end
        sum = sum + value
        i = i + 1
    end
    return sum
end

local function switch_step(sum, i)
    local selector = i & 7
    local value
    if selector == 0 then
        value = 7
    elseif selector == 1 then
        value = 19
    elseif selector == 2 then
        value = 3
    elseif selector == 3 then
        value = 29
    elseif selector == 4 then
        value = 11
    elseif selector == 5 then
        value = 23
    elseif selector == 6 then
        value = 5
    elseif selector == 7 then
        value = 17
    else
        value = 0
    end
    return sum + value
end

local function switch_call()
    local i, sum = 0, 0
    while i < __N__ do
        sum = switch_step(sum, i)
        i = i + 1
    end
    return sum
end

local function tail_sum(remaining, sum)
    if remaining == 0 then
        return sum
    end
    return tail_sum(remaining - 1, sum + remaining)
end

local function tail_recursion()
    return tail_sum(__N__, 0)
end

local function one_scalar(e)
    return e
end

local function call_one_arg_scalar()
    local call = one_scalar
    local i, sum = 0, 0
    while i < __N__ do
        sum = sum + call(13)
        i = i + 1
    end
    return sum
end

local function last_scalar(_a, _b, _c, _d, e)
    return e
end

local function call_multi_arg_scalar()
    local call = last_scalar
    local i, sum = 0, 0
    while i < __N__ do
        sum = sum + call(3, 5, 7, 11, 13)
        i = i + 1
    end
    return sum
end

local function one_ref(e)
    return e.value
end

local function call_one_arg_ref()
    local call = one_ref
    local e = {value = 13}
    local i, sum = 0, 0
    while i < __N__ do
        sum = sum + call(e)
        i = i + 1
    end
    return sum
end

local function last_ref(_a, _b, _c, _d, e)
    return e.value
end

local function call_multi_arg_ref()
    local call = last_ref
    local a, b, c, d, e = {value = 3}, {value = 5}, {value = 7}, {value = 11}, {value = 13}
    local i, sum = 0, 0
    while i < __N__ do
        sum = sum + call(a, b, c, d, e)
        i = i + 1
    end
    return sum
end

local function nested_loop()
    local sum = 0
    for i = 0, __N__ - 1 do
        local row = i & 31
        for j = 0, 15 do
            sum = sum + (row + j)
        end
    end
    return sum
end

return {
    switch_dispatch = switch_dispatch,
    switch_call = switch_call,
    tail_recursion = tail_recursion,
    call_one_arg_scalar = call_one_arg_scalar,
    call_multi_arg_scalar = call_multi_arg_scalar,
    call_one_arg_ref = call_one_arg_ref,
    call_multi_arg_ref = call_multi_arg_ref,
    nested_loop = nested_loop,
}
