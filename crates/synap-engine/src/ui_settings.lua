plugin "synap.settings" { api = 1 }

trait "synap.settings/ModelService@1" {
  read = { base_url = "text", model = "text", revision = "i64" },
  write = { configure = { args = { base_url = "text", model = "text", api_key = "text?" } } },
}

schema "synap.settings/model_service" {
  fields = { base_url = "text", model = "text", api_key = "text", revision = "i64" },
  args = { base_url = "text", model = "text", api_key = "text?" },
  construct = function(a)
    return { base_url = a.base_url, model = a.model, api_key = a.api_key or "", revision = 1 }
  end,
  doc = "当前库的模型服务。API Key 作为普通库数据同步和导出。",
}

impl "synap.settings/ModelService@1" {
  schema = "synap.settings/model_service@1",
  extract = function(r)
    return { base_url = r.base_url, model = r.model, revision = r.revision }
  end,
  configure = function(r, a)
    if a.api_key == nil and r.api_key ~= "" and r.base_url ~= a.base_url then
      error("更改端点时请重新填写 API Key")
    end
    r.base_url = a.base_url
    r.model = a.model
    r.api_key = a.api_key or r.api_key
    r.revision = r.revision + 1
    return r
  end,
}

projection "synap.settings/model_services" {
  from = "synap.settings/ModelService@1",
  map = function(t)
    return { 0 }, { id = t.id, model = t.ModelService.model, revision = t.ModelService.revision }
  end,
  index = true,
}

trait "synap.settings/DecisionService@1" {
  read = { endpoint = "text", model = "text", revision = "i64" },
  write = { configure = { args = { endpoint = "text", model = "text", api_key = "text?" } } },
}

schema "synap.settings/decision_service" {
  fields = { endpoint = "text", model = "text", api_key = "text", revision = "i64" },
  args = { endpoint = "text", model = "text", api_key = "text?" },
  construct = function(a)
    if not a.endpoint:match("%S") or not a.model:match("%S") then
      error("decision service requires endpoint and model")
    end
    if a.api_key ~= nil and a.api_key ~= "" and not a.api_key:match("%S") then
      error("decision API key is invalid")
    end
    return { endpoint = a.endpoint, model = a.model, api_key = a.api_key or "", revision = 1 }
  end,
  doc = "当前库的决策评分服务。API Key 作为普通库数据同步和导出，不进投影或搜索。",
}

impl "synap.settings/DecisionService@1" {
  schema = "synap.settings/decision_service@1",
  extract = function(r)
    return { endpoint = r.endpoint, model = r.model, revision = r.revision }
  end,
  configure = function(r, a)
    if not a.endpoint:match("%S") or not a.model:match("%S") then
      error("decision service requires endpoint and model")
    end
    if a.api_key ~= nil and a.api_key ~= "" and not a.api_key:match("%S") then
      error("decision API key is invalid")
    end
    if a.api_key == nil and r.api_key ~= "" and r.endpoint ~= a.endpoint then
      error("changing the endpoint requires a new API key or an explicit empty key")
    end
    r.endpoint = a.endpoint
    r.model = a.model
    if a.api_key ~= nil then r.api_key = a.api_key end
    r.revision = r.revision + 1
    return r
  end,
}

projection "synap.settings/decision_services" {
  from = "synap.settings/DecisionService@1",
  map = function(t)
    return { 0 }, { id = t.id, model = t.DecisionService.model, revision = t.DecisionService.revision }
  end,
  index = true,
}

trait "synap.settings/ViewPreference@1" {
  read = { scope = "text", choice = "text" },
  write = { select = { args = { choice = "text" } } },
}

schema "synap.settings/view_preference" {
  fields = { scope = "text", choice = "text" },
  args = { scope = "text", choice = "text" },
  construct = function(a) return { scope = a.scope, choice = a.choice } end,
}

impl "synap.settings/ViewPreference@1" {
  schema = "synap.settings/view_preference@1",
  extract = function(r) return { scope = r.scope, choice = r.choice } end,
  select = function(r, a) r.choice = a.choice return r end,
}

projection "synap.settings/view_preferences" {
  from = "synap.settings/ViewPreference@1",
  map = function(t)
    return { t.ViewPreference.scope }, { id = t.id, choice = t.ViewPreference.choice }
  end,
  index = true,
}
