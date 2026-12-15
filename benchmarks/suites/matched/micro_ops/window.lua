local N = __N__

local function window_delta(history, write, read, sample)
    history[write] = sample
    local baseline = history[read]
    if sample < baseline then
        return baseline - sample
    end
    return sample - baseline
end

local function delta_window()
    local history = {0, 0, 0, 0, 0, 0, 0, 0}
    local i, sum = 0, 0
    while i < N do
        local slot = i & 7
        local reference = slot == 2 and slot or (slot ~ 4)
        sum = sum + window_delta(history, slot + 1, reference + 1, (i & 255) - 128)
        i = i + 1
    end
    return sum + history[((N - 1) & 7) + 1]
end

return {delta_window = delta_window}
