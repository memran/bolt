View:filter("business_headline", function(value)
    local text = tostring(value or "")
    return string.upper(text)
end)

View:filter("headline_prefix", function(value, args)
    local prefix = "Bolt: "
    if args and args.prefix ~= nil then
        prefix = tostring(args.prefix)
    end
    return prefix .. string.upper(tostring(value or ""))
end)

View:register_function("headline_banner", function(args)
    local prefix = "Bolt: "
    local text = ""
    if args then
        if args.prefix ~= nil then
            prefix = tostring(args.prefix)
        end
        if args.text ~= nil then
            text = tostring(args.text)
        end
    end
    return prefix .. string.upper(text)
end)

not_found(function(req)
    return status(404).view("errors/404.html", {
        title = "Page not found",
        method = req.method,
        path = req.path,
    })
end)

require("routes.web")
require("routes.api")
