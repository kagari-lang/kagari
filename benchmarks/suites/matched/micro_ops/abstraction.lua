-- Lua counterparts for the matched harness. Table reads carry no Vec guard
-- or Buffer vacancy contract. Only the Kagari contrasts measure those costs.
local N = __N__
local cases = {}
local function step(x) return x + 1 end
local function increment(x, d) return x + d end
local function relay(x) return x end
local function forward(x) return relay(step(relay(x))) end

function cases.step_flat()
    local x = 0
    for i = 1, N do x = x + 1 end
    return x
end

local function apply(f)
    local x = 0
    for i = 1, N do x = f(x) end
    return x
end

function cases.step_call() return apply(step) end
function cases.step_forward() return apply(forward) end

function cases.step_generic()
    local x = 0
    for i = 1, N do x = increment(x, 1) end
    return x
end

local function set(c, x) c.value = x end
local function get(c) return c.value end

function cases.field_direct()
    local c, x = {value = 0}, 0
    for i = 1, N do c.value = x + 1; x = c.value end
    return x
end

function cases.field_getter()
    local c, x = {value = 0}, 0
    for i = 1, N do c.value = x + 1; x = get(c) end
    return x
end

function cases.field_methods()
    local c, x = {value = 0}, 0
    for i = 1, N do set(c, x + 1); x = get(c) end
    return x
end

function cases.option_branch()
    local x = 0
    for i = 0, N - 1 do if (i & 1) == 0 then x = x + 3 end end
    return x
end

function cases.result_branch()
    local x = 0
    for i = 0, N - 1 do x = x + ((i & 1) == 0 and 3 or -7) end
    return x
end

function cases.array_index()
    local a, x = {1,2,3,4,5,6,7,8}, 0
    for i = 0, N - 1 do x = x + a[(i & 7) + 1] end
    return x
end

cases.buffer_read = cases.array_index
cases.vec_index = cases.array_index

function cases.vec_get()
    local a, x = {1,2,3,4,5,6,7,8}, 0
    for i = 0, N - 1 do
        local v = a[(i & 7) + 1]
        if v then x = x + v end
    end
    return x
end

function cases.vec_iter()
    local a, x = {1,2,3,4,5,6,7,8}, 0
    for i = 1, N, 8 do
        for _, v in ipairs(a) do x = x + v end
    end
    return x
end

function cases.vec_each()
    local a, x = {1,2,3,4,5,6,7,8}, 0
    local function add(v) x = x + v end
    for i = 1, N, 8 do
        for _, v in ipairs(a) do add(v) end
    end
    return x
end

function cases.array_push_pop()
    local a, x, len = {}, 0, 0
    for i = 0, N - 1 do
        len = len + 1
        a[len] = (i & 7) + 1
        x = x + a[len]
        len = len - 1
    end
    return x
end

function cases.vec_push_pop()
    local a, x = {}, 0
    for i = 0, N - 1 do
        table.insert(a, (i & 7) + 1)
        x = x + table.remove(a)
    end
    return x
end

return cases
