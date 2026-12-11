/* VBScript grammar for XSLT extension procedures. No eval of generated JS.
 * Source is tokenized once; the interpreter evaluates the resulting tree. */
var __codexVBParser = (function () {
    'use strict';
    function syntax(message, token, code) {
        var e=new Error('VBScript syntax at line ' + (token ? token.line : '?') + ': ' + message);
        e.vb=code||1002;e.syntax=true;throw e;
    }
    function lex(source) {
        var out = [], i = 0, line = 1, c, start, value, match, closed;
        function put(kind, text) { out.push({k: kind, v: text, line: line}); }
        source = source.replace(/\r\n?/g, '\n');
        while (i < source.length) {
            c = source.charAt(i);
            if (c === ' ' || c === '\t' || c === '\f' || c === '\ufeff') { i++; continue; }
            if (c === '_' && (match = /^_[ \t]*\n/.exec(source.slice(i)))) { i += match[0].length; line++; continue; }
            if (c === '\n') { put('nl', '\n'); line++; i++; continue; }
            if (c === "'") { while (i < source.length && source.charAt(i) !== '\n') i++; continue; }
            if (c === '"') {
                i++; value = ''; closed = false;
                while (i < source.length) {
                    c = source.charAt(i++);
                    if (c === '"') { if (source.charAt(i) === '"') { value += '"'; i++; } else { closed=true; break; } }
                    else { if (c === '\n') syntax('newline in string', {line: line},1033); value += c; }
                }
                if (!closed) syntax('unterminated string', {line: line},1033);
                put('str', value); continue;
            }
            if (c === '#') {
                start = ++i; while (i < source.length && source.charAt(i) !== '#' && source.charAt(i) !== '\n') i++;
                if (source.charAt(i) !== '#') syntax('unterminated date', {line: line});
                put('date', source.slice(start, i++)); continue;
            }
            match = /^(?:&[hH][0-9a-fA-F]+|&[oO][0-7]+|(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?)/.exec(source.slice(i));
            if (match) { put('num', match[0]); i += match[0].length; continue; }
            match = /^[A-Za-z_][A-Za-z_0-9]*/.exec(source.slice(i));
            if (match) {
                value = match[0].toLowerCase(); i += match[0].length;
                if (value === 'rem' && (!out.length || out[out.length-1].k === 'nl' || out[out.length-1].v === ':')) {
                    while (i < source.length && source.charAt(i) !== '\n') i++; continue;
                }
                put('id', value); out[out.length-1].spelling=match[0]; continue;
            }
            if (/^(<>|<=|>=)/.test(source.slice(i))) { put('sym', source.slice(i, i+2)); i += 2; continue; }
            if ('+-*/\\^&=<>(),.:'.indexOf(c) >= 0) { put('sym', c); i++; continue; }
            syntax('unexpected character ' + c, {line: line},1032);
        }
        out.push({k:'eof', v:'<eof>', line:line}); return out;
    }
    var precedence = {imp:1, eqv:2, xor:3, or:4, and:5,
        '=':7, '<>':7, '<':7, '>':7, '<=':7, '>=':7, is:7,
        '&':8, '+':9, '-':9, mod:10, '\\':11, '*':12, '/':12, '^':14};
    function Parser(source) { this.tokens=lex(source); this.at=0; this.explicit=false; this.procedureKind=null; }
    Parser.prototype.peek=function (n) { return this.tokens[this.at+(n||0)] || this.tokens[this.tokens.length-1]; };
    Parser.prototype.take=function (v) { if (this.peek().v===v) {this.at++;return true;} return false; };
    Parser.prototype.need=function (v) { if(!this.take(v)) syntax('expected '+v+', got '+this.peek().v,this.peek(),v==='end'?1014:v===')'?1006:1002); };
    Parser.prototype.name=function () { var t=this.peek();if(t.k!=='id')syntax('identifier expected',t,1010);this.at++;return t.v; };
    Parser.prototype.endline=function () { return this.peek().k==='nl'||this.peek().k==='eof'||this.peek().v===':'; };
    Parser.prototype.separators=function () { while(this.peek().k==='nl'||this.peek().v===':')this.at++; };
    Parser.prototype.line=function () { if(!this.endline())syntax('end of statement expected',this.peek());this.separators(); };
    Parser.prototype.args=function (missing) {
        var out=[];this.need('(');
        if(!this.take(')')) { do {out.push(missing!==false&&this.peek().v===','?{k:'missing'}:this.expr(0));}while(this.take(','));this.need(')'); }
        return out;
    };
    Parser.prototype.expr=function (min) {
        var t=this.peek(), n, op, p, args;
        if(t.k==='num'||t.k==='str'||t.k==='date') {this.at++;n={k:'lit',t:t.k,v:t.v};}
        else if(this.take('(')) {n={k:'group',x:this.expr(0)};this.need(')');}
        else if(this.take('-')||this.take('+')) n={k:'unary',op:t.v,x:this.expr(13)};
        else if(this.take('not')) n={k:'unary',op:'not',x:this.expr(6)};
        else if(this.take('new')) n={k:'new',name:this.name()};
        else if(this.take('.')) n={k:'member',obj:{k:'with'},name:this.name()};
        else if(t.k==='id') {this.at++;n={k:'var',name:t.v};}
        else syntax('expression expected',t);
        for(;;) {
            if(this.take('.')) {n={k:'member',obj:n,name:this.name()};continue;}
            if(this.peek().v==='(') {args=this.args();n={k:'call',fn:n,args:args};continue;}
            op=this.peek().v;p=precedence[op];if(!p||p<min)break;
            this.at++;n={k:'binary',op:op,a:n,b:this.expr(p+1)};
        }
        return n;
    };
    Parser.prototype.until=function (stops) {
        var out=[];this.separators();
        while(this.peek().k!=='eof' && stops.indexOf(this.peek().v)<0) {
            out.push(this.statement());this.line();
        }
        return out;
    };
    Parser.prototype.inline=function () {
        var out=[];
        while(this.peek().k!=='nl' && this.peek().k!=='eof' && this.peek().v!=='else') {
            out.push(this.statement());if(!this.take(':'))break;
        }
        return out;
    };
    Parser.prototype.procedure=function (kind,property) {
        var name=this.name(),params=[],body,p;
        if(this.take('(')) {
            if(!this.take(')')) {
                do {p={byref:!this.take('byval')};if(p.byref)this.take('byref');p.name=this.name();params.push(p);}while(this.take(','));
                this.need(')');
            }
        }
        var outer=this.procedureKind;this.procedureKind=kind;
        this.line();body=this.until(['end']);this.need('end');this.need(property?'property':kind);
        this.procedureKind=outer;
        return {k:property?'property':'proc',kind:kind,name:name,params:params,body:body};
    };
    Parser.prototype.statement=function () {
        var t=this.peek().v, n, v, body, branches, cond, names, dims, params, until=false, after=false, kind;
        if(t==='public'||t==='private'||t==='default') {
            this.at++;
            if(['function','sub','property','default','public','private','const'].indexOf(this.peek().v)>=0)n=this.statement();
            else {
                names=[];do{v={name:this.name()};if(this.peek().v==='(')v.dims=this.args(false);names.push(v);}while(this.take(','));
                n={k:'dim',names:names};
            }
            if(t==='default')n.default=true;else n.visibility=t;
            return n;
        }
        if(this.take('option')) {this.need('explicit');this.explicit=true;return {k:'option'};}
        if(this.take('function'))return this.procedure('function');
        if(this.take('sub'))return this.procedure('sub');
        if(this.take('property')) {
            kind=this.name();if(['get','let','set'].indexOf(kind)<0)syntax('expected Get, Let or Set',this.peek());
            return this.procedure(kind,true);
        }
        if(this.take('class')) {
            v=this.peek().spelling;n=this.name();this.line();body=this.until(['end']);this.need('end');this.need('class');
            return {k:'class',name:n,spelling:v,body:body};
        }
        if(this.take('dim')||this.take('const')) {
            names=[];
            do {n={name:this.name()};if(this.peek().v==='(')n.dims=this.args(false);if(t==='const'){this.need('=');n.value=this.expr(0);}names.push(n);}while(this.take(','));
            return {k:t,names:names};
        }
        if(this.take('redim')) {
            v=this.take('preserve');names=[];
            do {n=this.name();dims=this.args(false);names.push({name:n,dims:dims});}while(this.take(','));
            return {k:'redim',preserve:v,names:names};
        }
        if(this.take('erase')) {names=[];do{names.push(this.expr(8));}while(this.take(','));return {k:'erase',items:names};}
        if(this.take('if')) {
            branches=[];cond=this.expr(0);this.need('then');
            if(this.peek().k!=='nl') {
                body=this.inline();branches.push({cond:cond,body:body});
                if(this.take('else'))branches.push({body:this.inline()});
                return {k:'if',branches:branches};
            }
            this.line();body=this.until(['elseif','else','end']);branches.push({cond:cond,body:body});
            while(this.take('elseif')) {cond=this.expr(0);this.need('then');this.line();body=this.until(['elseif','else','end']);branches.push({cond:cond,body:body});}
            if(this.take('else')) {this.line();branches.push({body:this.until(['end'])});}
            this.need('end');this.need('if');return {k:'if',branches:branches};
        }
        if(this.take('select')) {
            this.need('case');v=this.expr(0);this.line();branches=[];
            while(this.take('case')) {
                params=[];
                if(!this.take('else')){do{params.push(this.expr(0));}while(this.take(','));}
                this.line();body=this.until(['case','end']);branches.push({values:params,body:body});
            }
            this.need('end');this.need('select');return {k:'select',x:v,branches:branches};
        }
        if(this.take('for')) {
            kind=this.take('each')?'each':'for';n=this.name();
            if(kind==='each'){this.need('in');v=this.expr(0);}
            else {this.need('=');v=this.expr(0);this.need('to');cond=this.expr(0);params=this.take('step')?this.expr(0):null;}
            this.line();body=this.until(['next']);this.need('next');
            return {k:kind,name:n,x:v,end:cond,step:params,body:body};
        }
        if(this.take('while')) {
            cond=this.expr(0);this.line();body=this.until(['wend']);this.need('wend');return {k:'while',cond:cond,body:body};
        }
        if(this.take('do')) {
            if(this.take('while'))cond=this.expr(0);else if(this.take('until')){until=true;cond=this.expr(0);}
            this.line();body=this.until(['loop']);this.need('loop');
            if(this.take('while')){if(cond)syntax('duplicate loop condition',this.peek());after=true;cond=this.expr(0);}
            else if(this.take('until')){if(cond)syntax('duplicate loop condition',this.peek());after=true;until=true;cond=this.expr(0);}
            return {k:'do',cond:cond,body:body,until:until,after:after};
        }
        if(this.take('with')) {v=this.expr(0);this.line();body=this.until(['end']);this.need('end');this.need('with');return {k:'with',x:v,body:body};}
        if(this.take('exit')) {
            n=this.name();if(['function','sub','property','for','do'].indexOf(n)<0)syntax('invalid Exit target',this.peek());
            if(n==='function'&&this.procedureKind!=='function'||n==='sub'&&this.procedureKind!=='sub'||n==='property'&&['get','let','set'].indexOf(this.procedureKind)<0)syntax('Exit outside procedure',this.peek(),1039);
            return {k:'exit',target:n};
        }
        if(this.take('on')) {
            this.need('error');if(this.take('resume')){this.need('next');return {k:'onerror',resume:true};}
            this.need('goto');this.need('0');return {k:'onerror',resume:false};
        }
        if(this.take('call')) {v=this.expr(8);return {k:'invoke',x:v.k==='call'?v:{k:'call',fn:v,args:[]}};}
        kind=this.take('set')?'set':this.take('let')?'let':'let';
        // Comparisons belong to the RHS; an initial '=' denotes assignment.
        v=this.expr(8);
        if(this.take('='))return {k:'assign',target:v,x:this.expr(0),object:kind==='set'};
        if(v.k==='call') {
            if(v.args.length>1)syntax('parentheses require Call for a statement',this.peek());
            if(v.args.length===1)v.args[0]={k:'group',x:v.args[0]};
            return {k:'invoke',x:v};
        }
        params=[];
        if(!this.endline()&&this.peek().v!=='else'){do{params.push(this.peek().v===','?{k:'missing'}:this.expr(0));}while(this.take(','));}
        return {k:'invoke',x:{k:'call',fn:v,args:params}};
    };
    return function (source) {
        var p=new Parser(source), body=p.until([]);
        if(p.peek().k!=='eof')syntax('unexpected terminator',p.peek());
        return {body:body,explicit:p.explicit};
    };
}());
