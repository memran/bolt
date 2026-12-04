return function(req, next)
    req.trace = (req.trace or "") .. "[stamp]"
    return next(req)
end
