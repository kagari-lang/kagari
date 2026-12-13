local function interface_poly()
    local receiver = {value = 1, read = function(self) return self.value end}
    local second = {value = 2, read = function(self) return self.value end}
    local third = {value = 3, read = function(self) return self.value end}
    local i, sum = 0, 0
    while i < __N__ do
        sum = sum + receiver:read()
        receiver, second, third = second, third, receiver
        i = i + 1
    end
    return sum
end

local function closure_stateless()
    local next = function(value)
        return value + 1
    end
    local i, state = 0, 0
    while i < __N__ do
        state = next(state)
        i = i + 1
    end
    return state
end

local function closure_captured_read()
    local offset = 1
    local next = function(value)
        return value + offset
    end
    local i, state = 0, 0
    while i < __N__ do
        state = next(state)
        i = i + 1
    end
    return state
end

local function closure_captured_cell()
    local offset = 1
    local next = function(value)
        local result = value + offset
        offset = 1
        return result
    end
    local i, state = 0, 0
    while i < __N__ do
        state = next(state)
        i = i + 1
    end
    return state
end

return {
    interface_poly = interface_poly,
    closure_stateless = closure_stateless,
    closure_captured_read = closure_captured_read,
    closure_captured_cell = closure_captured_cell,
}
