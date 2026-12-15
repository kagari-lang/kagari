local N = __N__
local palette =
    "OAJDIBNGFLCKPEMHBFCIADOEMKJPGLNHLKCJBMIAHPGDFONEIMGFJDPHELOACNKB"
    .. "JLFMBEPIKDONGAHCADHLBMJGEKFPNICOHEMKABODJCINPFGLBNJGAKIODMFPEHCL"
    .. "PGCBEHJNKLOAIDFMCGMFBPIHDKALEONJKBNMLPJAOEDHFGICNILJOFEDCGAMHKBP"
    .. "AEOPBILFKDNGJCMHMDNKFJAIBLOHGPECJCOHLFMAPGIENDBKGEFACMBNJHDIPKLO"

local function decode_pixel(code)
    return string.byte(palette, code + 1)
end

local function palette_call()
    local i, sum = 0, 0
    while i < N do
        sum = sum + (i ~ decode_pixel(i & 255))
        i = i + 1
    end
    return sum
end

return {palette_call = palette_call}
