// synap-luau-check：对一份虚拟源码跑官方 Luau 静态分析。
//
// 只读标准输入，不读文件、不读配置、不解析 require，也不执行任何 Luau 代码。
// 输入是若干帧，每帧一行头 `<种类> <参数> <字节数>\n`，后跟内容和一个换行：
//   allow       -            空白分隔的全局名；不在里面的内建名一律移除
//   withhold    -            空白分隔的 `库.函数`，从内建库里移除
//   definitions -            类型环境（Luau 声明文件）
//   check       <模式>        待检查的源码，可以有多份，互不相关
//   outline     -            只解析，列出函数范围与局部变量引用；测试用它核对 syntax.rs
// 输出是每行一个 JSON 对象，行列从 0 开始，列按字节计。最后一行是 {"done":true}。
//
// 退出码：0 分析跑完（有没有诊断看输出）；2 输入或环境不合法；3 分析器内部错误或超时。

#include "Luau/Ast.h"
#include "Luau/BuiltinDefinitions.h"
#include "Luau/ConfigResolver.h"
#include "Luau/Error.h"
#include "Luau/ExperimentalFlags.h"
#include "Luau/FileResolver.h"
#include "Luau/Frontend.h"
#include "Luau/Normalize.h"
#include "Luau/Parser.h"
#include "Luau/Type.h"
#include "Luau/TypeArena.h"
#include "Luau/TypeFunction.h"
#include "Luau/TypePack.h"
#include "Luau/TypeUtils.h"
#include "Luau/UnifierSharedState.h"

#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <iostream>
#include <iterator>
#include <map>
#include <optional>
#include <set>
#include <sstream>
#include <string>
#include <unordered_map>
#include <unordered_set>
#include <vector>

#if defined(__unix__) || defined(__APPLE__)
#include <sys/resource.h>
#endif
#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#endif

namespace
{

// 单份源码的类型计算时限。超时按失败报告，不当作通过。
constexpr double kModuleSeconds = 20;
constexpr size_t kMaxInput = 32u << 20;
constexpr size_t kMaxMemory = size_t(2) << 30;

struct Frame
{
    std::string kind;
    std::string argument;
    std::string body;
};

[[noreturn]] void fail(int code, const std::string& message)
{
    fprintf(stderr, "synap-luau-check: %s\n", message.c_str());
    exit(code);
}

std::vector<Frame> readFrames()
{
    std::string input;
    char buffer[1 << 16];
    while (size_t size = fread(buffer, 1, sizeof(buffer), stdin))
    {
        input.append(buffer, size);
        if (input.size() > kMaxInput)
            fail(2, "input is too large");
    }

    std::vector<Frame> frames;
    size_t at = 0;
    while (at < input.size())
    {
        size_t end = input.find('\n', at);
        if (end == std::string::npos)
            fail(2, "truncated frame header");
        std::istringstream header(input.substr(at, end - at));
        Frame frame;
        size_t size = 0;
        if (!(header >> frame.kind >> frame.argument >> size) || size > input.size() - end - 1)
            fail(2, "malformed frame header");
        frame.body = input.substr(end + 1, size);
        at = end + 1 + size;
        if (at >= input.size() || input[at] != '\n')
            fail(2, "frame is not terminated");
        ++at;
        frames.push_back(std::move(frame));
    }
    return frames;
}

std::vector<std::string> words(const std::string& text)
{
    std::istringstream stream(text);
    return {std::istream_iterator<std::string>(stream), std::istream_iterator<std::string>()};
}

std::string quote(const std::string& text)
{
    std::string out = "\"";
    for (unsigned char c : text)
    {
        if (c == '"' || c == '\\')
        {
            out += '\\';
            out += char(c);
        }
        else if (c < 0x20)
        {
            char escaped[8];
            snprintf(escaped, sizeof(escaped), "\\u%04x", c);
            out += escaped;
        }
        else
            out += char(c);
    }
    return out + "\"";
}

// 只认内存里的虚拟文件。
struct Sources : Luau::FileResolver
{
    std::unordered_map<Luau::ModuleName, std::string> files;

    std::optional<Luau::SourceCode> readSource(const Luau::ModuleName& name) override
    {
        auto it = files.find(name);
        if (it == files.end())
            return std::nullopt;
        return Luau::SourceCode{it->second, Luau::SourceCode::Module};
    }

    std::optional<Luau::ModuleInfo> resolveModule(const Luau::ModuleInfo*, Luau::AstExpr*, const Luau::TypeCheckLimits&) override
    {
        return std::nullopt;
    }
};

struct Modes : Luau::ConfigResolver
{
    std::unordered_map<Luau::ModuleName, Luau::Config> configs;
    Luau::Config fallback;

    const Luau::Config& getConfig(const Luau::ModuleName& name, const Luau::TypeCheckLimits&) const override
    {
        auto it = configs.find(name);
        return it == configs.end() ? fallback : it->second;
    }
};

void withholdGlobals(Luau::Frontend& frontend, const std::unordered_set<std::string>& allowed)
{
    Luau::ScopePtr scope = frontend.globals.globalScope;
    std::vector<Luau::Symbol> removed;
    for (const auto& [symbol, binding] : scope->bindings)
        if (!allowed.count(symbol.c_str()))
            removed.push_back(symbol);
    for (const Luau::Symbol& symbol : removed)
        scope->bindings.erase(symbol);
}

void withholdMembers(Luau::Frontend& frontend, const std::vector<std::string>& members)
{
    for (const std::string& member : members)
    {
        size_t dot = member.find('.');
        if (dot == std::string::npos)
            fail(2, "`" + member + "` is not library.function");
        std::string library = member.substr(0, dot);
        for (auto& [symbol, binding] : frontend.globals.globalScope->bindings)
        {
            if (library != symbol.c_str())
                continue;
            if (Luau::TableType* table = Luau::getMutable<Luau::TableType>(Luau::follow(binding.typeId)))
                table->props.erase(member.substr(dot + 1));
        }
    }
}

// 类型环境里的类型描述宿主怎样读取插件交回的值。宿主只读不写，也接受缺席的可选字段，
// 而分析器按“可写的表”比较，会要求数组元素类型完全相同、可选字段必须写出来，
// 从而拒绝“先建局部表再返回”的普通写法。目标类型来自宿主时按读取的规则复核一次。
struct Host
{
    Luau::Frontend& frontend;
    const Luau::Module& module;
    Luau::TypeArena arena;
    Luau::InternalErrorReporter reporter;
    Luau::UnifierSharedState state{&reporter};
    Luau::Normalizer normalizer{&arena, frontend.builtinTypes, Luau::NotNull{&state}, Luau::SolverMode::New};
    Luau::TypeCheckLimits limits;
    Luau::TypeFunctionRuntime runtime{Luau::NotNull{&reporter}, Luau::NotNull{&limits}};
    std::set<std::pair<Luau::TypeId, Luau::TypeId>> assumed;

    Host(Luau::Frontend& frontend, const Luau::Module& module)
        : frontend(frontend)
        , module(module)
    {
    }

    bool owns(Luau::TypeId type) const
    {
        type = Luau::follow(type);
        if (type->owningArena == &frontend.globals.globalTypes)
            return true;
        // `T?` 的外层可能在插件自己的模块里重建过。
        const Luau::UnionType* options = Luau::get<Luau::UnionType>(type);
        return options && std::any_of(options->options.begin(), options->options.end(), [&](Luau::TypeId option) {
            return Luau::follow(option)->owningArena == &frontend.globals.globalTypes;
        });
    }

    bool accepts(const Luau::TypeError& error)
    {
        const Luau::TypeMismatch* mismatch = Luau::get_if<Luau::TypeMismatch>(&error.data);
        assumed.clear();
        return mismatch && owns(mismatch->wantedType) && reads(mismatch->givenType, mismatch->wantedType);
    }

    // 宿主按 `wanted` 读取 `given` 是否总能读到合法的值。
    bool reads(Luau::TypeId given, Luau::TypeId wanted)
    {
        given = Luau::follow(given);
        wanted = Luau::follow(wanted);
        if (!assumed.insert({given, wanted}).second || isSubtype(given, wanted))
            return true;
        if (const Luau::UnionType* options = Luau::get<Luau::UnionType>(given))
            return std::all_of(options->options.begin(), options->options.end(), [&](Luau::TypeId option) {
                return reads(option, wanted);
            });
        if (const Luau::UnionType* options = Luau::get<Luau::UnionType>(wanted))
            return std::any_of(options->options.begin(), options->options.end(), [&](Luau::TypeId option) {
                return reads(given, option);
            });
        if (const Luau::FunctionType* wantedFunction = Luau::get<Luau::FunctionType>(wanted))
            return calls(Luau::get<Luau::FunctionType>(given), wantedFunction);
        const Luau::TableType* wantedTable = Luau::get<Luau::TableType>(wanted);
        const Luau::TableType* givenTable = Luau::get<Luau::TableType>(given);
        return wantedTable && givenTable && readsTable(givenTable, wantedTable);
    }

private:
    bool isSubtype(Luau::TypeId given, Luau::TypeId wanted)
    {
        return Luau::isSubtype(given, wanted, Luau::NotNull{&arena}, frontend.builtinTypes, Luau::NotNull{module.getModuleScope().get()},
            Luau::NotNull{&normalizer}, Luau::NotNull{&runtime}, Luau::NotNull{&reporter});
    }

    bool readsTable(const Luau::TableType* given, const Luau::TableType* wanted)
    {
        for (const auto& [name, property] : wanted->props)
        {
            if (!property.readTy)
                return false;
            auto found = given->props.find(name);
            if (found != given->props.end())
            {
                if (!found->second.readTy || !reads(*found->second.readTy, *property.readTy))
                    return false;
            }
            else if (!Luau::isOptional(*property.readTy))
                return false;
        }
        if (!wanted->indexer)
            return true;
        // 数组只看下标项；开放映射连同写出来的字段一起看。
        if (given->indexer && (!reads(given->indexer->indexType, wanted->indexer->indexType) ||
                                  !reads(given->indexer->indexResultType, wanted->indexer->indexResultType)))
            return false;
        bool named = Luau::isString(wanted->indexer->indexType);
        return std::all_of(given->props.begin(), given->props.end(), [&](const auto& item) {
            return named && item.second.readTy && reads(*item.second.readTy, wanted->indexer->indexResultType);
        });
    }

    // 作者给回调写了完整签名时，比较的是整个函数：参数由宿主给，返回值由宿主读。
    bool calls(const Luau::FunctionType* given, const Luau::FunctionType* wanted)
    {
        if (!given || !given->generics.empty() || !given->genericPacks.empty())
            return false;
        auto [givenParams, givenRest] = Luau::flatten(given->argTypes);
        auto [wantedParams, wantedRest] = Luau::flatten(wanted->argTypes);
        for (size_t index = 0; index < givenParams.size(); ++index)
        {
            if (index < wantedParams.size() ? !isSubtype(wantedParams[index], givenParams[index]) : !Luau::isOptional(givenParams[index]))
                return false;
        }
        auto [givenResults, givenMore] = Luau::flatten(given->retTypes);
        auto [wantedResults, wantedMore] = Luau::flatten(wanted->retTypes);
        for (size_t index = 0; index < wantedResults.size(); ++index)
        {
            if (index < givenResults.size() ? !reads(givenResults[index], wantedResults[index]) : !Luau::isOptional(wantedResults[index]))
                return false;
        }
        return givenResults.size() <= wantedResults.size() || wantedMore.has_value();
    }
};

// 交给宿主的表字面量里写了宿主不认识的字段。分析器把多余字段当作合法的更窄类型，
// 运行时却会拒绝，或者悄悄丢掉。
struct UnknownFields : Luau::AstVisitor
{
    const Host& host;
    const Luau::Module& module;
    std::map<Luau::Position, std::pair<Luau::Location, std::string>> found;
    // 外层回调交给宿主的返回类型；自己写的内层函数压空。
    std::vector<std::vector<Luau::TypeId>> returns;

    UnknownFields(const Host& host, const Luau::Module& module)
        : host(host)
        , module(module)
    {
    }

    bool visit(Luau::AstExprTable* literal) override
    {
        if (const Luau::TypeId* expected = module.astExpectedTypes.find(literal))
            compare(literal, *expected);
        return true;
    }

    bool visit(Luau::AstExprFunction* function) override
    {
        std::vector<Luau::TypeId> results;
        if (const Luau::TypeId* expected = module.astExpectedTypes.find(function))
        {
            Luau::TypeId type = Luau::follow(*expected);
            if (std::optional<Luau::TypeId> present = Luau::get<Luau::UnionType>(type) ? unwrap(type) : type)
                if (const Luau::FunctionType* signature = Luau::get<Luau::FunctionType>(*present); signature && host.owns(*present))
                    results = Luau::flatten(signature->retTypes).first;
        }
        returns.push_back(std::move(results));
        function->body->visit(this);
        returns.pop_back();
        return false;
    }

    bool visit(Luau::AstStatReturn* statement) override
    {
        if (!returns.empty())
            for (size_t index = 0; index < std::min(returns.back().size(), statement->list.size); ++index)
                compare(statement->list.data[index], returns.back()[index]);
        return true;
    }

private:
    static std::optional<Luau::TypeId> unwrap(Luau::TypeId type)
    {
        std::optional<Luau::TypeId> present;
        for (Luau::TypeId option : Luau::get<Luau::UnionType>(type)->options)
        {
            if (Luau::isNil(option))
                continue;
            if (present)
                return std::nullopt;
            present = Luau::follow(option);
        }
        return present;
    }

    void compare(Luau::AstExpr* expr, Luau::TypeId expected)
    {
        if (Luau::AstExprGroup* group = expr->as<Luau::AstExprGroup>())
            return compare(group->expr, expected);
        if (Luau::AstExprIfElse* choice = expr->as<Luau::AstExprIfElse>())
        {
            compare(choice->trueExpr, expected);
            return compare(choice->falseExpr, expected);
        }
        Luau::AstExprTable* literal = expr->as<Luau::AstExprTable>();
        std::vector<const Luau::TableType*> shapes;
        if (!literal || !collect(expected, shapes) || shapes.empty())
            return;
        for (const Luau::AstExprTable::Item& item : literal->items)
        {
            const Luau::AstExprConstantString* key = item.key ? item.key->as<Luau::AstExprConstantString>() : nullptr;
            if (item.key && !key)
                continue; // 计算出来的键
            std::vector<Luau::TypeId> types;
            for (const Luau::TableType* shape : shapes)
            {
                auto property = key ? shape->props.find(std::string(key->value.data, key->value.size)) : shape->props.end();
                if (property != shape->props.end())
                    types.push_back(property->second.readTy.value_or(expected));
                else if (shape->indexer && Luau::isString(shape->indexer->indexType) == bool(key))
                    types.push_back(shape->indexer->indexResultType);
            }
            if (types.empty() && key)
                found.insert({key->location.begin, {key->location, "unknown field `" + std::string(key->value.data, key->value.size) + "`"}});
            if (types.size() == 1)
                compare(item.value, types.front());
        }
    }

    // 期望里只要有一种说不清的形状（any、unknown），就不下结论。
    bool collect(Luau::TypeId type, std::vector<const Luau::TableType*>& shapes) const
    {
        type = Luau::follow(type);
        if (const Luau::UnionType* options = Luau::get<Luau::UnionType>(type))
            return std::all_of(options->options.begin(), options->options.end(), [&](Luau::TypeId option) {
                return collect(option, shapes);
            });
        if (const Luau::TableType* table = Luau::get<Luau::TableType>(type))
        {
            shapes.push_back(table);
            return host.owns(type);
        }
        return !Luau::get<Luau::AnyType>(type) && !Luau::get<Luau::UnknownType>(type) && !Luau::get<Luau::ErrorType>(type);
    }
};

// 回调不返回值就是返回 nil。返回类型全部可空时，走到函数末尾是合法写法。
bool acceptsNothing(const Luau::TypeError& error)
{
    const Luau::FunctionExitsWithoutReturning* exits = Luau::get_if<Luau::FunctionExitsWithoutReturning>(&error.data);
    if (!exits)
        return false;
    for (Luau::TypeId type : Luau::flatten(exits->expectedReturnType).first)
        if (!Luau::isOptional(type))
            return false;
    return true;
}

void report(size_t check, const Luau::Location& location, const char* kind, const std::string& message)
{
    printf("{\"check\":%zu,\"kind\":\"%s\",\"line\":%u,\"column\":%u,\"end_line\":%u,\"end_column\":%u,\"message\":%s}\n",
        check, kind, location.begin.line, location.begin.column, location.end.line, location.end.column, quote(message).c_str());
}

// 官方解析器眼中的函数范围，和每个局部变量引用指向的声明。
struct Outline : Luau::AstVisitor
{
    static void print(const char* kind, const Luau::Position& a, const Luau::Position& b)
    {
        printf("{\"%s\":[%u,%u,%u,%u]}\n", kind, a.line, a.column, b.line, b.column);
    }

    bool visit(Luau::AstExprFunction* node) override
    {
        print("function", node->location.begin, node->location.end);
        return true;
    }

    bool visit(Luau::AstExprLocal* node) override
    {
        print("local", node->location.begin, node->local->location.begin);
        return true;
    }
};

void outline(const std::string& source)
{
    Luau::Allocator allocator;
    Luau::AstNameTable names(allocator);
    Luau::ParseResult result = Luau::Parser::parse(source.data(), source.size(), names, allocator);
    for (const Luau::ParseError& error : result.errors)
        report(0, error.getLocation(), "syntax", error.getMessage());
    Outline visitor;
    result.root->visit(&visitor);
}

std::string describe(const Luau::TypeError& error, Sources& sources)
{
    // 官方文案建议「先给它赋值」，而插件的全局表是只读的。
    if (const Luau::UnknownSymbol* symbol = Luau::get_if<Luau::UnknownSymbol>(&error.data);
        symbol && symbol->context == Luau::UnknownSymbol::Binding)
        return "unknown global `" + symbol->name + "`: plugins only see their own locals and the host's pure libraries";
    return Luau::toString(error, Luau::TypeErrorToStringOptions{&sources});
}

} // namespace

int main(int argc, char** argv)
{
    if (argc == 2 && strcmp(argv[1], "--version") == 0)
    {
        printf("synap-luau-check luau %s\n", SYNAP_LUAU_VERSION);
        return 0;
    }
    if (argc != 1)
        fail(2, "usage: synap-luau-check [--version]  (frames on standard input)");

#ifdef _WIN32
    _setmode(_fileno(stdin), _O_BINARY);
    _setmode(_fileno(stdout), _O_BINARY);
#endif
#if defined(__linux__)
    rlimit limit{kMaxMemory, kMaxMemory};
    setrlimit(RLIMIT_AS, &limit);
#endif

    // 稳定分支的默认开关：把已经放开的行为一起打开，和官方命令行一致。
    for (Luau::FValue<bool>* flag = Luau::FValue<bool>::list; flag; flag = flag->next)
        if (strncmp(flag->name, "Luau", 4) == 0 && !Luau::isAnalysisFlagExperimental(flag->name))
            flag->value = true;

    std::vector<Frame> frames = readFrames();

    Sources sources;
    Modes modes;
    Luau::FrontendOptions options;
    options.moduleTimeLimitSec = kModuleSeconds;
    options.retainFullTypeGraphs = true;
    Luau::Frontend frontend(Luau::SolverMode::New, &sources, &modes, options);

    try
    {
        Luau::registerBuiltinGlobals(frontend, frontend.globals);

        std::vector<Luau::ModuleName> checks;
        for (const Frame& frame : frames)
        {
            if (frame.kind == "allow")
            {
                std::vector<std::string> names = words(frame.body);
                withholdGlobals(frontend, {names.begin(), names.end()});
            }
            else if (frame.kind == "withhold")
                withholdMembers(frontend, words(frame.body));
            else if (frame.kind == "definitions")
            {
                Luau::LoadDefinitionFileResult result =
                    frontend.loadDefinitionFile(frontend.globals, frontend.globals.globalScope, frame.body, "@synap", false);
                for (const Luau::ParseError& error : result.parseResult.errors)
                    fail(2, "definitions:" + std::to_string(error.getLocation().begin.line + 1) + ": " + error.getMessage());
                if (result.module)
                    for (const Luau::TypeError& error : result.module->errors)
                        fail(2, "definitions:" + std::to_string(error.location.begin.line + 1) + ": " + Luau::toString(error));
                if (!result.success)
                    fail(2, "definitions were rejected");
            }
            else if (frame.kind == "check")
            {
                Luau::Config config;
                if (frame.argument == "strict")
                    config.mode = Luau::Mode::Strict;
                else if (frame.argument == "nonstrict")
                    config.mode = Luau::Mode::Nonstrict;
                else
                    fail(2, "unknown mode `" + frame.argument + "`");
                Luau::ModuleName name = "plugin" + std::to_string(checks.size());
                sources.files[name] = frame.body;
                modes.configs[name] = config;
                checks.push_back(name);
            }
            else if (frame.kind == "outline")
                outline(frame.body);
            else
                fail(2, "unknown frame `" + frame.kind + "`");
        }
        Luau::freeze(frontend.globals.globalTypes);

        for (size_t index = 0; index < checks.size(); ++index)
        {
            Luau::CheckResult result = frontend.check(checks[index]);
            if (!result.timeoutHits.empty())
                fail(3, "type checking did not finish within " + std::to_string(int(kModuleSeconds)) + " seconds");
            Luau::ModulePtr module = frontend.moduleResolver.getModule(checks[index]);
            if (!module || !module->hasModuleScope())
                fail(3, "the analyzer produced no module");
            Host host(frontend, *module);
            if (const Luau::SourceModule* parsed = frontend.getSourceModule(checks[index]))
            {
                UnknownFields fields(host, *module);
                parsed->root->visit(&fields);
                for (const auto& [position, field] : fields.found)
                    report(index, field.first, "type", field.second);
            }
            for (const Luau::TypeError& error : result.errors)
            {
                if (acceptsNothing(error) || host.accepts(error))
                    continue;
                if (const Luau::SyntaxError* syntax = Luau::get_if<Luau::SyntaxError>(&error.data))
                    report(index, error.location, "syntax", syntax->message);
                else
                    report(index, error.location, "type", describe(error, sources));
            }
        }
    }
    catch (const std::exception& error)
    {
        fail(3, error.what());
    }
    printf("{\"done\":true}\n");
    return 0;
}
