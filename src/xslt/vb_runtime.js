/* Portable VBScript values and execution. ASTs come from vb_parser.js.
 * The surrounding Duktape heap and cancellation hook belong to one XSLT run. */
var __codexVB = (function () {
    'use strict';
    function V(k,v,t) { return {k:k,v:v,t:t}; }
    var EMPTY=V('empty'), NULL=V('null'), NOTHING=V('object',null), MISSING=V('error',448), has=Object.prototype.hasOwnProperty;
    function fail(code,description) {var e=new Error(description||('VBScript error '+code));e.vb=code;throw e;}
    function num(n,t) {if(!isFinite(n))fail(6);return V('number',n,t||5);}
    function integer(n) {return num(n,n>=-32768&&n<=32767?2:3);}
    function str(s) {return V('string',s);}
    function bool(b) {return V('boolean',!!b);}
    function scalar(v) {
        if(v.k==='instance') {
            v=v.v.program.defaultReference(v.v,[],v.v.program.global).get();
            if(v.k==='instance'||v.k==='object')fail(13);
        }
        if(v.k==='object') {
            if(!v.v)fail(91);
            if(typeof v.v.text==='string')return str(v.v.text);
            fail(438);
        }
        return v;
    }
    function number(v) {
        v=scalar(v);
        if(v.k==='empty')return 0;
        if(v.k==='null')fail(94);
        if(v.k==='boolean')return v.v?-1:0;
        if(v.k==='date')return ole(v.v);
        if(v.k==='number')return v.v;
        if(v.k==='string') {
            var s=v.v.trim();
            if(/^&h[\da-f]+$/i.test(s))return parseInt(s.slice(2),16)|0;
            if(/^&o[0-7]+$/i.test(s))return parseInt(s.slice(2),8)|0;
            s=s.replace(',','.');
            if(!/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?$/i.test(s))fail(13);
            var n=Number(s);if(!isFinite(n))fail(6);return n;
        }
        fail(13);
    }
    function text(v) {
        v=scalar(v);
        if(v.k==='empty')return '';
        if(v.k==='null')fail(94);
        if(v.k==='boolean')return v.v?'Истина':'Ложь';
        if(v.k==='number')return String(v.v).replace('.',',');
        if(v.k==='date')return dateText(v.v);
        if(v.k==='string')return v.v;
        fail(13);
    }
    function truth(v) {
        if(v.k==='null')return false;
        if(v.k==='string'&&/^(true|false|истина|ложь)$/i.test(v.v))return /^(true|истина)$/i.test(v.v);
        return number(v)!==0;
    }
    function round(n) {
        var f=Math.floor(n),d=n-f;
        return d===0.5?(f%2===0?f:f+1):Math.round(n);
    }
    function int32(v) {var n=round(number(v));if(n<-2147483648||n>2147483647)fail(6);return n|0;}
    function trunc(n) {return n<0?Math.ceil(n):Math.floor(n);}
    function typename(v) {
        return {empty:'Empty',null:'Null',string:'String',boolean:'Boolean',date:'Date',array:'Variant()',error:'Error'}[v.k] ||
            (v.k==='number'?({2:'Integer',3:'Long',4:'Single',5:'Double',6:'Currency',17:'Byte'}[v.t]||'Double'):
            v.k==='instance'?v.v.definition.spelling:v.v?'IXMLDOMNode':'Nothing');
    }
    function vartype(v) {return {empty:0,null:1,string:8,boolean:11,date:7,array:8204,object:9,instance:9,error:10}[v.k] || v.t || 0;}
    function dayNumber(d) {return (Date.UTC(d.getFullYear(),d.getMonth(),d.getDate())-Date.UTC(1899,11,30))/86400000;}
    function ole(d) {if(d.vbSerial!==undefined)return d.vbSerial;var day=dayNumber(d),fraction=(d.getHours()*3600000+d.getMinutes()*60000+d.getSeconds()*1000+d.getMilliseconds())/86400000;return day<0?day-fraction:day+fraction;}
    function fromOle(n) {
        if(!isFinite(n))fail(13);
        var d=new Date(Date.UTC(1899,11,30)+(trunc(n)+Math.abs(n%1))*86400000);
        if(d.getUTCFullYear()<100||d.getUTCFullYear()>9999)fail(13);
        var local=new Date(d.getUTCFullYear(),d.getUTCMonth(),d.getUTCDate(),d.getUTCHours(),d.getUTCMinutes(),d.getUTCSeconds(),d.getUTCMilliseconds());local.vbSerial=n;return local;
    }
    function pad(n) {return n<10?'0'+n:String(n);}
    function shortDate(d) {return pad(d.getDate())+'.'+pad(d.getMonth()+1)+'.'+d.getFullYear();}
    function longTime(d) {return d.getHours()+':'+pad(d.getMinutes())+':'+pad(d.getSeconds());}
    function dateText(d) {return dayNumber(d)===0?longTime(d):shortDate(d)+((d.getHours()||d.getMinutes()||d.getSeconds())?' '+longTime(d):'');}
    function date(v,literal) {
        if(v.k==='date')return v.v;
        if(v.k!=='string')return fromOle(number(v));
        var s=v.v.trim(),m,y,mo,da,h=0,mi=0,se=0,ampm=/\s+(AM|PM)$/i.exec(s);
        if(ampm)s=s.slice(0,ampm.index);
        m=/^(\d{1,2})[.,\/-](\d{1,2})$/.exec(s);
        if(m){da=+m[1];mo=+m[2];if(mo>12){mo=+m[1];da=+m[2];}s=da+'.'+mo+'.'+new Date().getFullYear();}
        m=/^(?:(\d{1,4})[.\/-](\d{1,2})[.\/-](\d{1,4}))?(?:\s*(\d{1,2}):(\d{2})(?::(\d{2}))?)?$/.exec(s);
        if(!m||!m[1]&&!m[4])fail(13);
        if(m[1]) {
            if(m[1].length===4){y=+m[1];mo=+m[2];da=+m[3];}
            else {y=+m[3];if(y<100)y+=y<30?2000:1900;mo=+(literal&&s.indexOf('/')>=0?m[1]:m[2]);da=+(literal&&s.indexOf('/')>=0?m[2]:m[1]);if(!literal&&mo>12&&da<=12){var swapped=mo;mo=da;da=swapped;}}
        }else {y=1899;mo=12;da=30;}
        if(m[4]){h=+m[4];mi=+m[5];se=+(m[6]||0);}
        if(ampm){if(!m[4]||h>12)fail(13);if(h===12)h=0;if(ampm[1].toUpperCase()==='PM')h+=12;}
        if(mo<1||mo>12||da<1||da>31||h>23||mi>59||se>59)fail(13);
        var d=new Date(y,mo-1,da,h,mi,se);if(d.getMonth()!==mo-1)fail(13);return d;
    }
    function binary(op,a,b,typed) {
        var x,y,types, comparison;
        if(op==='is') {if(['object','instance'].indexOf(a.k)<0||['object','instance'].indexOf(b.k)<0)fail(424);return bool(a.v===b.v);}
        a=scalar(a);b=scalar(b);
        if(op==='&') {if(a.k==='null'&&b.k==='null')return NULL;return str((a.k==='null'?'':text(a))+(b.k==='null'?'':text(b)));}
        if(op==='and'||op==='or'||op==='xor'||op==='eqv'||op==='imp') {
            if(a.k==='null'||b.k==='null') {
                var other=a.k==='null'?b:a;
                if(op==='and'&&other.k!=='null'&&int32(other)===0)return other.k==='boolean'?bool(false):integer(0);
                if(op==='or'&&other.k!=='null'&&int32(other)===-1)return other.k==='boolean'?bool(true):integer(-1);
                if(op==='imp'&&((a.k!=='null'&&int32(a)===0)||(b.k!=='null'&&int32(b)===-1)))return other.k==='boolean'?bool(true):integer(-1);
                return NULL;
            }
            x=int32(a);y=int32(b);x=op==='and'?x&y:op==='or'?x|y:op==='xor'?x^y:op==='eqv'?~(x^y):(~x)|y;
            return a.k==='boolean'&&b.k==='boolean'?bool(x!==0):integer(x);
        }
        if(a.k==='null'||b.k==='null')return NULL;
        if(['=','<>','<','>','<=','>='].indexOf(op)>=0) {
            if(a.k==='string'&&b.k==='string'){x=a.v;y=b.v;}
            else if(a.k==='empty'&&b.k==='string'){x='';y=b.v;}
            else if(b.k==='empty'&&a.k==='string'){x=a.v;y='';}
            else if(!typed&&a.k==='string'&&b.k!=='string'){x=1;y=0;}
            else if(!typed&&b.k==='string'&&a.k!=='string'){x=0;y=1;}
            else{x=number(a);y=number(b);}
            comparison=x<y?-1:x>y?1:0;
            return bool(op==='='?comparison===0:op==='<>'?comparison!==0:op==='<'?comparison<0:op==='>'?comparison>0:op==='<='?comparison<=0:comparison>=0);
        }
        if(op==='+'&&((a.k==='string'&&b.k==='string')||(a.k==='empty'&&b.k==='string')||(b.k==='empty'&&a.k==='string')))return str(text(a)+text(b));
        x=number(a);y=number(b);
        if(op==='\\'||op==='mod') {x=round(x);y=round(y);if(y===0)fail(11);return integer(op==='\\'?trunc(x/y):x%y);}
        if(op==='/'&&y===0)fail(11);
        var result=op==='+'?x+y:op==='-'?x-y:op==='*'?x*y:op==='/'?x/y:Math.pow(x,y);
        if((a.k==='date'||b.k==='date')&&(op==='+'||op==='-')&&!(a.k==='date'&&b.k==='date'&&op==='-'))return V('date',fromOle(result));
        types=(a.k==='number'?a.t:2)>3||(b.k==='number'?b.t:2)>3||op==='/'||op==='^';
        return !types&&Math.floor(result)===result&&Math.abs(result)<=2147483647?integer(result):num(result);
    }
    function array(bounds,dynamic) {
        var size=1,i;for(i=0;i<bounds.length;i++){if(bounds[i]<0)fail(9);size*=bounds[i]+1;if(size>10000000)fail(7);}
        var items=[];if(bounds.length)for(i=0;i<size;i++)items.push(EMPTY);
        return V('array',{bounds:bounds,items:items,dynamic:dynamic});
    }
    function index(a,args) {
        if(args.length!==a.bounds.length)fail(9);var n=0,m=1,i,p;
        for(i=0;i<args.length;i++){p=int32(args[i]);if(p<0||p>a.bounds[i])fail(9);n+=p*m;m*=a.bounds[i]+1;}return n;
    }
    // VBScript class events follow Variant ownership, not the JavaScript GC.
    // Array copies own their elements; temporary references last a statement.
    function retain(v) {
        if(v.k==='instance')v.v.refs++;
        else if(v.k==='array') {
            var a=v.v;if(!a.refs)a.items.forEach(retain);a.refs=(a.refs||0)+1;
        }
        return v;
    }
    function release(v) {
        if(v.k==='instance') {if(--v.v.refs===0)v.v.program.disposeInstance(v.v);}
        else if(v.k==='array'&&--v.v.refs===0)v.v.items.forEach(release);
    }
    function cell(value,constant,owner) {
        retain(value);
        var c={get:function(){return value;},set:function(v){
            if(constant)fail(500,'Illegal assignment to constant');
            if(value.k==='array'&&value.v.locked&&value.v!==v.v)fail(10);
            retain(v);var old=value;value=v;release(old);
        },clear:function(){var old=value;value=EMPTY;release(old);}};
        if(owner)owner.owned.push(c);return c;
    }
    function copyValue(v) {
        // Variant array assignment copies storage; object members retain identity.
        return v.k==='array'?V('array',{bounds:v.v.bounds.slice(),items:v.v.items.map(copyValue),dynamic:v.v.dynamic}):v;
    }
    function Frame(program,parent,instance) {this.program=program;this.parent=parent;this.vars=Object.create(null);this.owned=[];this.instance=instance;this.resume=false;this.withs=[];this.explicit=program.explicit;this.functions=null;this.localClasses=null;}
    Frame.prototype.close=function(){for(var i=this.owned.length-1;i>=0;i--)this.owned[i].clear();this.owned=[];};
    Frame.prototype.find=function(name,create) {
        if(has.call(this.vars,name))return this.vars[name];
        if(this.dynamicTarget){var dynamic=this.dynamicTarget.find(name,false);if(dynamic)return dynamic;}
        if(this.instance&&has.call(this.instance.fields,name))return this.instance.fields[name];
        if(this.instance&&has.call(this.instance.properties,name))return this.program.propertyReference(this.instance,this.instance.properties[name],[],this,true);
        if(this.parent){var found=this.parent.find(name,false);if(found)return found;}
        if(!create)return null;
        if(this.functions&&this.functions[name]||this.program.functions[name])fail(501,'Illegal assignment to function: '+name);
        if(this.explicit)fail(500,'Variable is undefined: '+name);
        var owner=this.dynamicTarget||this;return owner.vars[name]=cell(EMPTY,false,owner);
    };
    function raw(v) {
        if(v.k==='number'||v.k==='string'||v.k==='boolean'||v.k==='object')return v.v;
        if(v.k==='date')return ole(v.v);
        return undefined;
    }
    function wrap(v) {
        if(v===undefined)return EMPTY;if(v===null)return NOTHING;
        return typeof v==='string'?str(v):typeof v==='number'?num(v):typeof v==='boolean'?bool(v):V('object',v);
    }
    function Program(tree) {
        this.explicit=tree.explicit;this.functions=Object.create(null);this.classes=Object.create(null);
        this.temps=[];this.aborting=false;
        this.err={number:0,description:'',source:''};this.global=new Frame(this,null,null);
        this.global.functions=this.functions;
        this.builtins=library(this);this.collect(tree.body,this.global,true);this.run(tree.body,this.global);
    }
    Program.prototype.hold=function(value) {
        if(value.k==='instance'||value.k==='array'){retain(value);this.temps.push(value);}return value;
    };
    Program.prototype.clearTemps=function(mark) {while(this.temps.length>mark)release(this.temps.pop());};
    Program.prototype.condition=function(expression,frame) {
        var mark=this.temps.length;
        try{return truth(this.eval(expression,frame));}finally{this.clearTemps(mark);}
    };
    Program.prototype.disposeInstance=function(instance) {
        if(instance.finalizing||instance.disposed)return;
        instance.finalizing=true;
        try {
            if(instance.ready&&!instance.terminated&&!this.aborting&&!this.suppressTermination) {
                instance.terminated=true;
                var proc=instance.methods.class_terminate;
                if(proc)try{this.invoke(proc,[],this.global,instance);}
                catch(e){if(!e.vb){this.aborting=true;throw e;}if(!e.preserveErr){this.err.number=e.vb;this.err.description=e.message;}}
            }
        }finally {
            instance.finalizing=false;
            if(instance.refs===0){
                instance.disposed=true;
                var suppressed=this.suppressTermination;
                if(!instance.ready)this.suppressTermination=true;
                try{for(var i=0;i<instance.owned.length;i++)instance.owned[i].clear();instance.owned=[];}
                finally{this.suppressTermination=suppressed;}
            }
        }
    };
    Program.prototype.collect=function(body,frame,top) {
        var self=this;
        body.forEach(function(s){
            if(s.k==='proc'){if(!top||s.default)fail(1002,'Invalid procedure declaration');if(has.call(self.functions,s.name))fail(1041);self.functions[s.name]=s;}
            else if(s.k==='property')fail(1048,'Property requires a Class block');
            else if(s.k==='class'){if(!top||has.call(self.classes,s.name))fail(1041);self.prepareClass(s);self.classes[s.name]=s;}
            else if(s.k==='dim'||s.k==='const')s.names.forEach(function(n){if(has.call(frame.vars,n.name))fail(1041);frame.vars[n.name]=cell(n.value?self.eval(n.value,frame):EMPTY,s.k==='const',frame);});
            else if(s.body)self.collect(s.body,frame,false);
            else if(s.branches)s.branches.forEach(function(b){self.collect(b.body,frame,false);});
        });
    };
    Program.prototype.dynamic=function(value,caller,global,expression) {
        // Execute has its own error/Option Explicit context but reuses the
        // caller's cells. Functions it declares never capture caller locals.
        if(value.k!=='string'){if(expression)return value;fail(13);}
        var self=this,target=global?this.global:caller,f=new Frame(this,target.parent,target.instance);
        f.explicit=false;f.dynamicCode=true;f.functions=target.functions;f.localClasses=target.localClasses;f.withs=global?[]:target.withs;f.dynamicTarget=target;
        if(expression) {
            var parsed=__codexVBParser('__eval_result = '+value.v);
            if(parsed.body.length!==1||parsed.body[0].k!=='assign')fail(1002);
            f.vars=target.vars;return this.eval(parsed.body[0].x,f);
        }
        var tree=__codexVBParser(value.v),names=Object.create(null),declarations=[];
        f.explicit=tree.explicit;
        // Preflight before installing declarations or executing any statement.
        function scan(body) {
            body.forEach(function(s){
                if(s.k==='dim'||s.k==='const')s.names.forEach(function(n){if(names[n.name])fail(1041);names[n.name]=s.k;declarations.push({kind:s.k,node:n});});
                else if(s.k==='property')fail(1048);
                else if(s.k==='proc'){if(s.default)fail(1002);s.explicit=tree.explicit;s.dynamicCode=true;}
                else if(s.k==='class'){self.prepareClass(s);s.dynamicCode=true;s.body.forEach(function(p){if(p.k==='proc'||p.k==='property'){p.explicit=tree.explicit;p.dynamicCode=true;}});}
                else if(s.body)scan(s.body);else if(s.branches)s.branches.forEach(function(b){scan(b.body);});
            });
        }
        scan(tree.body);
        declarations.forEach(function(d){
            var n=d.node,existing=target.find(n.name,false);
            if(d.kind==='const'&&target===self.global&&existing)fail(1041);
        });
        f.functions=target.functions||(target.functions=Object.create(null));
        f.localClasses=target.localClasses||(target.localClasses=Object.create(null));
        function install(body) {
            body.forEach(function(s){
                if(s.k==='proc')f.functions[s.name]=s;
                else if(s.k==='class'){if(target===self.global)self.classes[s.name]=s;else f.localClasses[s.name]=true;}
                else if(s.body)install(s.body);else if(s.branches)s.branches.forEach(function(b){install(b.body);});
            });
        }
        install(tree.body);
        declarations.forEach(function(d){
            var n=d.node,existing=target.find(n.name,false),binding;
            if(d.kind==='const')binding=cell(self.eval(n.value,f),true,existing?f:target);
            else binding=existing||cell(EMPTY,false,target);
            f.vars[n.name]=binding;if(!existing)target.vars[n.name]=binding;
        });
        f.dynamicTarget=target;
        try{this.run(tree.body,f);return EMPTY;}finally{f.close();}
    };
    Program.prototype.prepareClass=function(definition) {
        var names=Object.create(null),properties=Object.create(null),defaultName=null;
        definition.body.forEach(function(s){
            if(s.k==='dim')s.names.forEach(function(n){if(names[n.name])fail(1041);names[n.name]='field';});
            else if(s.k==='proc'||s.k==='property') {
                if((s.name==='class_initialize'||s.name==='class_terminate')&&(s.k!=='proc'||s.kind!=='sub'||s.params.length))fail(1002,'Class event must be a parameterless Sub');
                if(s.k==='property') {
                    if(names[s.name]&&names[s.name]!=='property')fail(1041);
                    var p=properties[s.name]||(properties[s.name]=Object.create(null));
                    if(p[s.kind]||s.kind!=='get'&&!s.params.length)fail(1041);
                    p[s.kind]=s;names[s.name]='property';
                }else {if(names[s.name])fail(1041);names[s.name]='method';}
                if(s.default) {
                    if(s.visibility==='private'||defaultName||['get','function','sub'].indexOf(s.kind)<0)fail(1002,'Invalid Default member');
                    defaultName=s.name;
                }
            }else fail(1002,'Invalid class member');
        });
        Object.keys(properties).forEach(function(name){
            var p=properties[name],counts=[];
            ['get','let','set'].forEach(function(kind){if(p[kind])counts.push(p[kind].params.length-(kind==='get'?0:1));});
            if(counts.some(function(n){return n!==counts[0];}))fail(1041,'Property arguments disagree');
        });
        definition.properties=properties;definition.defaultName=defaultName;
    };
    Program.prototype.propertyReference=function(instance,property,args,caller,internal) {
        var self=this;
        function accessor(kind) {
            var proc=property[kind];
            if(!proc||proc.visibility==='private'&&(!internal||caller.instance!==instance))fail(438);
            return proc;
        }
        return {property:true,
            get:function(){return self.invoke(accessor('get'),args,caller,instance);},
            set:function(value,object){return self.invoke(accessor(object?'set':'let'),args.concat([{k:'value',value:value}]),caller,instance);}
        };
    };
    Program.prototype.defaultReference=function(instance,args,caller) {
        var name=instance.definition.defaultName,self=this;
        if(!name)fail(438);
        if(instance.properties[name])return this.propertyReference(instance,instance.properties[name],args,caller);
        return {property:true,get:function(){return self.invoke(instance.methods[name],args,caller,instance);},set:function(){fail(438);}};
    };
    Program.prototype.member=function(obj,name,caller,args) {
        var self=this;
        if(obj.k==='instance') {
            if(has.call(obj.v.properties,name))return this.propertyReference(obj.v,obj.v.properties[name],args||[],caller);
            if(obj.v.visibility[name]==='private')fail(438);
            if(has.call(obj.v.fields,name))return {property:true,field:true,get:obj.v.fields[name].get,set:obj.v.fields[name].set};
            if(has.call(obj.v.methods,name))return cell(V('method',{instance:obj.v,proc:obj.v.methods[name]}),true);
            fail(438);
        }
        if(obj.k!=='object')fail(424);
        if(!obj.v)fail(91);
        if(obj.v===this.err) {
            if(name==='raise')return cell(V('builtin',function(a){var code=int32(a[0]);self.err.source=a[1]?text(a[1]):'';fail(code,a[2]?text(a[2]):undefined);}),true);
            if(name==='clear')return cell(V('builtin',function(){self.err.number=0;self.err.description='';self.err.source='';return EMPTY;}),true);
            if(['number','description','source'].indexOf(name)<0)fail(438);
            return {get:function(){return wrap(obj.v[name]);},set:function(v){obj.v[name]=name==='number'?int32(v):text(v);}};
        }
        var allowed={length:'length',item:'item',nextnode:'nextNode',reset:'reset',text:'text',xml:'xml',nodename:'nodeName',nodetype:'nodeType',getattribute:'getAttribute'};
        var key=allowed[name];if(!key||!(key in obj.v))fail(438,'Unsupported XML member '+name);
        return {get:function(){var x=obj.v[key];return typeof x==='function'?V('builtin',function(a){return wrap(x.apply(obj.v,a.map(raw)));}):wrap(x);},set:function(){fail(70,'XML input is read-only');}};
    };
    Program.prototype.reference=function(n,f) {
        var self=this;
        if(n.k==='var')return f.find(n.name,true);
        if(n.k==='member')return this.member(this.eval(n.obj,f),n.name,f);
        if(n.k==='call') {
            // Procedures are values, not assignable references. Do not execute
            // one here and execute it again when binding a ByRef argument.
            if(n.fn.k==='var'&&(f.functions&&f.functions[n.fn.name]||this.functions[n.fn.name]||typeof this.builtins[n.fn.name]==='function'||f.instance&&f.instance.methods[n.fn.name]))fail(13);
            var binding,a,args;
            if(n.fn.k==='var'&&f.instance&&f.instance.properties[n.fn.name])return this.propertyReference(f.instance,f.instance.properties[n.fn.name],n.args,f,true);
            if(n.fn.k==='member') {
                binding=this.member(this.eval(n.fn.obj,f),n.fn.name,f,n.args);
                if(binding.property&&!binding.field)return binding;
                a=binding.get();
            }else a=this.eval(n.fn,f);
            if(a.k==='instance')return this.defaultReference(a.v,n.args,f);
            args=n.args.map(function(v){return self.eval(v,f);});
            if(a.k==='array'){var i=index(a.v,args);return {property:!!(binding&&binding.property),get:function(){return a.v.items[i];},set:function(v){retain(v);var old=a.v.items[i];a.v.items[i]=v;release(old);}};}
        }
        fail(13,'Assignable variable expected');
    };
    Program.prototype.eval=function(n,f) {
        return this.hold(this.evaluate(n,f));
    };
    Program.prototype.evaluate=function(n,f) {
        var self=this,v,c,p,a,b,name;
        switch(n.k) {
        case 'missing':return MISSING;
        case 'value':return n.value;
        case 'lit':
            if(n.t==='str')return str(n.v);if(n.t==='date')return V('date',date(str(n.v),true));
            if(/^&h/i.test(n.v))return integer(parseInt(n.v.slice(2),16)|0);
            if(/^&o/i.test(n.v))return integer(parseInt(n.v.slice(2),8)|0);
            v=Number(n.v);return /[.e]/i.test(n.v)||v>2147483647?num(v):integer(v);
        case 'group':return this.eval(n.x,f);
        case 'with':if(!f.withs.length)fail(424);return f.withs[f.withs.length-1];
        case 'var':
            name=n.name;
            if(name==='empty')return EMPTY;if(name==='null')return NULL;if(name==='nothing')return NOTHING;
            if(name==='true'||name==='false')return bool(name==='true');
            if(name==='err')return V('object',this.err);
            if(name==='me'&&f.instance)return V('instance',f.instance);
            c=f.find(name,false);if(c)return c.get();
            if(f.instance&&f.instance.methods[name])return this.invoke(f.instance.methods[name],[],f,f.instance);
            if(f.functions&&f.functions[name])return this.invoke(f.functions[name],[],f,null);
            if(this.functions[name])return this.invoke(this.functions[name],[],f,null);
            if(this.builtins[name]!==undefined){v=this.builtins[name];return typeof v==='function'?v([],f):v;}
            return f.find(name,true).get();
        case 'member':
            v=this.member(this.eval(n.obj,f),n.name,f).get();
            if(v.k==='builtin')return v.v([],f);
            if(v.k==='method')return this.invoke(v.v.proc,[],f,v.v.instance);
            return v;
        case 'unary':
            v=this.eval(n.x,f);if(v.k==='null')return NULL;
            if(n.op==='not')return v.k==='boolean'?bool(!v.v):integer(~int32(v));
            return num((n.op==='-'?-1:1)*number(v),v.k==='number'?v.t:2);
        case 'binary':return binary(n.op,this.eval(n.a,f),this.eval(n.b,f),n.a.k==='lit'||n.b.k==='lit');
        case 'call':
            if(n.fn.k==='var') {
                name=n.fn.name;
                if(f.instance&&f.instance.properties[name])return this.propertyReference(f.instance,f.instance.properties[name],n.args,f,true).get();
                if(f.instance&&f.instance.methods[name])return this.invoke(f.instance.methods[name],n.args,f,f.instance);
                if(f.functions&&f.functions[name])return this.invoke(f.functions[name],n.args,f,null);
                if(this.functions[name])return this.invoke(this.functions[name],n.args,f,null);
                if(typeof this.builtins[name]==='function')return this.builtins[name](n.args.map(function(x){return self.eval(x,f);}),f);
            }
            if(n.fn.k==='member') {
                c=this.member(this.eval(n.fn.obj,f),n.fn.name,f,n.args);
                if(c.property&&!c.field)return c.get();
                v=c.get();
            }else v=this.eval(n.fn,f);
            if(v.k==='method')return this.invoke(v.v.proc,n.args,f,v.v.instance);
            if(v.k==='instance')return this.defaultReference(v.v,n.args,f).get();
            a=n.args.map(function(x){return self.eval(x,f);});
            if(v.k==='builtin')return v.v(a,f);
            if(v.k==='array')return v.v.items[index(v.v,a)];
            if(v.k==='object'&&v.v&&v.v.item)return wrap(v.v.item(raw(a[0])));
            fail(13);
        case 'new':
            p=this.classes[n.name];if(!p||f.dynamicCode&&!p.dynamicCode||f.localClasses&&f.localClasses[n.name])fail(506,'Undefined class '+n.name);
            v={definition:p,program:this,properties:p.properties,fields:Object.create(null),methods:Object.create(null),visibility:Object.create(null),owned:[],refs:0,ready:false};
            this.hold(V('instance',v));
            p.body.forEach(function(s){
                if(s.k==='dim')s.names.forEach(function(x){
                    v.fields[x.name]=cell(x.dims?array(x.dims.map(function(d){return int32(self.eval(d,f));}),!x.dims.length):EMPTY,false,v);
                    v.visibility[x.name]=s.visibility;
                });
                else if(s.k==='proc'){v.methods[s.name]=s;v.visibility[s.name]=s.visibility;}
            });
            if(v.methods.class_initialize)this.invoke(v.methods.class_initialize,[],f,v);
            v.ready=true;
            return V('instance',v);
        }
        fail(1002,'Unknown expression');
    };
    Program.prototype.invoke=function(proc,args,caller,instance,values) {
        var self=this, f=new Frame(this,this.global,instance), result;
        if(proc.explicit!==undefined)f.explicit=proc.explicit;
        f.dynamicCode=!!proc.dynamicCode;
        if(args.length!==proc.params.length)fail(450);
        if(instance)retain(V('instance',instance));
        try {
        if(proc.kind==='function'||proc.kind==='get')f.vars[proc.name]=cell(EMPTY,false,f);
        proc.params.forEach(function(p,i){
            var n=args[i],ref,mark=self.temps.length;
            if(!values&&p.byref&&['var','member','call'].indexOf(n.k)>=0) {
                try{ref=self.reference(n,caller);}catch(e){if(!e.vb)throw e;}
            }
            if(ref&&ref.property)ref=cell(copyValue(ref.get()),false,f);
            var value=ref?null:values?n:self.eval(n,caller);
            if(value)value=copyValue(value);
            f.vars[p.name]=ref||cell(value,false,f);
            // The parameter now owns its evaluated value. Keeping another
            // statement temporary would delay termination after reassignment.
            self.clearTemps(mark);
        });
        this.collect(proc.body,f,false);this.run(proc.body,f);
        result=f.vars[proc.name];return this.hold(proc.kind==='function'||proc.kind==='get'?result.get():EMPTY);
        }catch(e){if(!e.vb)this.aborting=true;else {if(!e.preserveErr){this.err.number=e.vb;this.err.description=e.message;}e.preserveErr=true;}throw e;}
        finally{try{f.close();}finally{if(instance)release(V('instance',instance));}}
    };
    Program.prototype.run=function(body,f) {
        var i,flow,mark;
        for(i=0;i<body.length;i++) {
            mark=this.temps.length;
            try {try{flow=this.statement(body[i],f);}finally{this.clearTemps(mark);}if(flow)return flow;}
            catch(e) {
                // Duktape cancellation and allocation/stack errors must not be
                // swallowed by the script's On Error Resume Next.
                if(!e.vb){this.aborting=true;throw e;}
                if(!e.preserveErr){this.err.number=e.vb;this.err.description=e.message;}
                if(!f.resume)throw e;
            }
        }
    };
    Program.prototype.statement=function(s,f) {
        var self=this,v,ref,flow,i,n,end,step,items,a,old;
        switch(s.k) {
        case 'option':case 'proc':case 'class':return;
        case 'const':return;
        case 'dim':
            s.names.forEach(function(x){
                if(!x.dims)return;
                if(f.vars[x.name].get().k==='array')fail(10);
                v=array(x.dims.map(function(d){return int32(self.eval(d,f));}),!x.dims.length);
                f.vars[x.name].set(v);
            });return;
        case 'redim':
            s.names.forEach(function(x){ref=f.find(x.name,true);old=ref.get();a=array(x.dims.map(function(d){return int32(self.eval(d,f));}),true);
                if(old.k==='array'&&!old.v.dynamic)fail(10);
                if(s.preserve&&old.k==='array') {
                    if(old.v.bounds.length!==a.v.bounds.length&&old.v.bounds.length)fail(9);
                    for(i=0;i<a.v.bounds.length-1;i++)if(old.v.bounds[i]!==a.v.bounds[i])fail(9);
                    for(i=0;i<Math.min(old.v.items.length,a.v.items.length);i++)a.v.items[i]=old.v.items[i];
                }
                ref.set(a);
            });return;
        case 'erase':s.items.forEach(function(x){ref=self.reference(x,f);a=ref.get();if(a.k!=='array')fail(13);ref.set(array(a.v.dynamic?[]:a.v.bounds,a.v.dynamic));});return;
        case 'assign':
            v=this.eval(s.x,f);
            if(s.object&&v.k!=='object'&&v.k!=='instance')fail(424);
            if(!s.object&&(v.k==='object'||v.k==='instance'))v=scalar(v);
            ref=this.reference(s.target,f);
            if(!s.object&&!ref.property&&(old=ref.get()).k==='instance')ref=this.defaultReference(old.v,[],f);
            ref.set(copyValue(v),s.object);return;
        case 'invoke':this.eval(s.x,f);return;
        case 'if':
            for(i=0;i<s.branches.length;i++){a=s.branches[i];if(!a.cond||this.condition(a.cond,f))return this.run(a.body,f);}return;
        case 'select':
            v=this.eval(s.x,f);
            for(i=0;i<s.branches.length;i++){a=s.branches[i];if(!a.values.length||a.values.some(function(x){return truth(binary('=',v,self.eval(x,f)));}))return this.run(a.body,f);}return;
        case 'for':
            ref=f.find(s.name,true);n=number(this.eval(s.x,f));end=number(this.eval(s.end,f));step=s.step?number(this.eval(s.step,f)):1;
            ref.set(num(n));
            while(step>=0?n<=end:n>=end){flow=this.run(s.body,f);if(flow){if(flow==='for')return;return flow;}n=number(ref.get())+step;ref.set(num(n));}return;
        case 'each':
            v=this.eval(s.x,f);if(v.k==='array')items=v.v.items.slice();
            else if(v.k==='object'&&v.v&&typeof v.v.length==='number'){items=[];for(i=0;i<v.v.length;i++)items.push(wrap(v.v.item(i)));}
            else fail(451);
            ref=f.find(s.name,true);
            if(v.k==='array')v.v.locked=(v.v.locked||0)+1;
            try{for(i=0;i<items.length;i++){ref.set(items[i]);flow=this.run(s.body,f);if(flow){if(flow==='for')return;return flow;}}}
            finally{if(v.k==='array')v.v.locked--;}
            return;
        case 'while':case 'do':
            for(;;) {
                if(s.cond&&!s.after && this.condition(s.cond,f)===!!s.until)break;
                flow=this.run(s.body,f);if(flow){if(flow==='do'&&s.k==='do')return;return flow;}
                if(s.cond&&s.after && this.condition(s.cond,f)===!!s.until)break;
            }return;
        case 'with':f.withs.push(this.eval(s.x,f));try{return this.run(s.body,f);}finally{f.withs.pop();}
        case 'onerror':f.resume=s.resume;this.err.number=0;this.err.description='';return;
        case 'exit':return s.target;
        }
        fail(1002,'Unsupported statement '+s.k);
    };
    function library(program) {
        var b=Object.create(null);
        function fn(name,min,max,body) {b[name]=function(a,f){if(a.length<min||a.length>max)fail(450);return body(a,f);};}
        function unary(name,body) {fn(name,1,1,function(a){return body(a[0]);});}
        function stringfn(name,min,max,body) {fn(name,min,max,function(a){if(a.some(function(v){return v.k==='null';}))return NULL;return body(a);});}
        function compareMode(value) {var mode=value===undefined?0:int32(value);if(mode!==0&&mode!==1)fail(5);return mode===1;}
        function firstDay(value) {var n=value===undefined?1:int32(value);if(n===0)n=2;if(n<1||n>7)fail(5);return n;}
        function firstWeek(value) {var n=value===undefined?1:int32(value);if(n===0)n=2;if(n<1||n>3)fail(5);return n;}
        function abbreviated(value) {if(value===undefined||value===MISSING)return false;if(value.k==='null')fail(94);return truth(value);}
        function weekStart(year,first,rule) {
            var jan=new Date(year,0,1),offset=(jan.getDay()+8-first)%7,start=dayNumber(jan)-offset;
            if(rule===2&&offset>3||rule===3&&offset>0)start+=7;return start;
        }
        var months=['Январь','Февраль','Март','Апрель','Май','Июнь','Июль','Август','Сентябрь','Октябрь','Ноябрь','Декабрь'];
        var monthShort=['янв','фев','мар','апр','май','июн','июл','авг','сен','окт','ноя','дек'];
        var monthGenitive=['января','февраля','марта','апреля','мая','июня','июля','августа','сентября','октября','ноября','декабря'];
        var weekdays=['воскресенье','понедельник','вторник','среда','четверг','пятница','суббота'],weekdayShort=['Вс','Пн','Вт','Ср','Чт','Пт','Сб'];
        function formatOption(value,defaultValue) {
            if(value===undefined||value===MISSING)return defaultValue;
            var n=int32(value);if(n===-2)return defaultValue;if(n!==-1&&n!==0)fail(5);return n===-1;
        }
        function fixedDecimal(n,digits,precision) {
            // Automation first converts the numeric Variant to decimal digits,
            // then rounds half away from zero. Binary toFixed differs at 1.005.
            var parts=n.toPrecision(precision).split('e'),exponent=parts[1]?Number(parts[1]):0;
            var dot=parts[0].indexOf('.'),decimal=(dot<0?parts[0].length:dot)+exponent;
            var chars=parts[0].replace('.',''),point=decimal;
            if(point<=0){chars=new Array(1-point).join('0')+chars;point=0;}
            if(point>chars.length)chars+=new Array(point-chars.length+1).join('0');
            var cut=point+digits,roundUp=chars.length>cut&&chars.charAt(cut)>='5';
            chars=chars.slice(0,cut);if(chars.length<cut)chars+=new Array(cut-chars.length+1).join('0');
            if(roundUp){var i=chars.length-1;while(i>=0&&chars.charAt(i)==='9')i--;if(i<0){chars='1'+new Array(chars.length+1).join('0');point++;}else chars=chars.slice(0,i)+String(Number(chars.charAt(i))+1)+new Array(chars.length-i).join('0');}
            return [chars.slice(0,point)||'0',chars.slice(point)];
        }
        function formattedNumber(a,kind) {
            if(a[0].k==='null')fail(13);
            var n=number(a[0])*(kind==='percent'?100:1),digits=a[1]===undefined||a[1]===MISSING?-1:int32(a[1]);
            if(digits===-1)digits=2;if(digits<0)fail(5);if(digits>10000000)fail(7);
            var leading=formatOption(a[2],true),brackets=formatOption(a[3],false),group=formatOption(a[4],true);
            if(!isFinite(n))fail(6);
            var parts=fixedDecimal(Math.abs(n),digits,a[0].t===4?7:15),out=parts[0];
            if(group)out=out.replace(/\B(?=(\d{3})+(?!\d))/g,'\u00a0');
            if(!leading&&parts[0]==='0'&&digits)out='';
            if(digits)out+=','+parts[1];
            if(kind==='currency')out+=' \u20bd';else if(kind==='percent')out+='%';
            if(n<0)out=brackets?'('+out+')':'-'+out;return str(out);
        }
        b.vbcrlf=str('\r\n');b.vbcr=str('\r');b.vblf=str('\n');b.vbtab=str('\t');b.vbnullchar=str('\0');b.vbnullstring=str('');
        b.vbtrue=integer(-1);b.vbfalse=integer(0);b.vbusedefault=integer(-2);
        ['empty','null','integer','long','single','double','currency','date','string','object','error','boolean','variant'].forEach(function(n,i){b['vb'+n]=integer(i);});
        b.vbarray=integer(8192);b.vbbyte=integer(17);b.vbbinarycompare=integer(0);b.vbtextcompare=integer(1);
        ['usesystem','sunday','monday','tuesday','wednesday','thursday','friday','saturday'].forEach(function(n,i){b['vb'+n]=integer(i);});
        ['generaldate','longdate','shortdate','longtime','shorttime'].forEach(function(n,i){b['vb'+n]=integer(i);});
        b.vbfirstjan1=integer(1);b.vbfirstfourdays=integer(2);b.vbfirstfullweek=integer(3);
        unary('cstr',function(v){return str(text(v));});unary('cdbl',function(v){return num(number(v));});
        unary('csng',function(v){var a=new Float32Array(1);a[0]=number(v);return num(a[0],4);});
        unary('ccur',function(v){return num(round(number(v)*10000)/10000,6);});
        unary('cint',function(v){var n=round(number(v));if(n<-32768||n>32767)fail(6);return num(n,2);});
        unary('clng',function(v){return num(int32(v),3);});
        unary('cbyte',function(v){var n=round(number(v));if(n<0||n>255)fail(6);return num(n,17);});
        unary('cbool',function(v){if(v.k==='null')fail(94);return bool(truth(v));});
        unary('typename',function(v){return str(typename(v));});unary('vartype',function(v){return integer(vartype(v));});
        unary('isnull',function(v){return bool(v.k==='null');});unary('isempty',function(v){return bool(v.k==='empty');});
        unary('isarray',function(v){return bool(v.k==='array');});unary('isobject',function(v){return bool(v.k==='object'||v.k==='instance');});
        unary('isnumeric',function(v){if(v.k==='null'||v.k==='date')return bool(false);try{number(v);return bool(true);}catch(e){if(!e.vb)throw e;return bool(false);}});
        unary('isdate',function(v){try{date(v);return bool(true);}catch(e){if(!e.vb)throw e;return bool(false);}});
        unary('cdate',function(v){return V('date',date(v));});
        ['abs','sgn','int','fix','sqr','exp','log','sin','cos','tan','atn'].forEach(function(name){unary(name,function(v){if(v.k==='null')return NULL;var n=number(v),x;
            x=name==='abs'?Math.abs(n):name==='sgn'?(n===0?0:n<0?-1:1):name==='int'?Math.floor(n):name==='fix'?trunc(n):name==='sqr'?Math.sqrt(n):name==='atn'?Math.atan(n):Math[name](n);return num(x);});});
        fn('round',1,2,function(a){if(a[0].k==='null')return NULL;var places=a.length>1?int32(a[1]):0;if(places<0||places>28)fail(5);var scale=Math.pow(10,places);return num(round(number(a[0])*scale)/scale);});
        unary('hex',function(v){return str((int32(v)>>>0).toString(16).toUpperCase());});unary('oct',function(v){return str((int32(v)>>>0).toString(8));});
        stringfn('len',1,1,function(a){return num(text(a[0]).length,3);});
        stringfn('lcase',1,1,function(a){return str(text(a[0]).toLowerCase());});stringfn('ucase',1,1,function(a){return str(text(a[0]).toUpperCase());});
        ['trim','ltrim','rtrim'].forEach(function(n){stringfn(n,1,1,function(a){return str(text(a[0]).replace(n==='trim'?/^ +| +$/g:n==='ltrim'?/^ +/:/ +$/g,''));});});
        ['left','right'].forEach(function(n){stringfn(n,2,2,function(a){var s=text(a[0]),count=int32(a[1]);if(count<0)fail(5);return str(n==='left'?s.slice(0,count):count?s.slice(Math.max(0,s.length-count)):'');});});
        stringfn('mid',2,3,function(a){var s=text(a[0]),start=int32(a[1]),len=a.length>2?int32(a[2]):s.length;if(start<1||len<0)fail(5);return str(s.substr(start-1,len));});
        stringfn('strreverse',1,1,function(a){return str(text(a[0]).split('').reverse().join(''));});
        fn('space',1,1,function(a){var n=int32(a[0]);if(n<0||n>10000000)fail(5);return str(new Array(n+1).join(' '));});
        fn('string',2,2,function(a){var n=int32(a[0]),s=a[1].k==='string'?text(a[1]).charAt(0):String.fromCharCode(int32(a[1])&255);if(n<0||n>10000000||!s)fail(5);return str(new Array(n+1).join(s));});
        unary('ascw',function(v){var s=text(v);if(!s.length)fail(5);var n=s.charCodeAt(0);return integer(n>32767?n-65536:n);});
        unary('chrw',function(v){var n=int32(v);if(n<-32768||n>65535)fail(5);return str(String.fromCharCode(n&65535));});
        // The application uses Windows-1251 for the ANSI Asc/Chr functions on every host.
        var ansi='ЂЃ‚ѓ„…†‡€‰Љ‹ЊЌЋЏђ‘’“”•–—\u0098™љ›њќћџ\u00a0ЎўЈ¤Ґ¦§Ё©Є«¬\u00ad®Ї°±Ііґµ¶·ё№є»јЅѕї';
        for(var ci=0;ci<64;ci++)ansi+=String.fromCharCode(1040+ci);
        unary('asc',function(v){var s=text(v);if(!s.length)fail(5);var n=s.charCodeAt(0),i=ansi.indexOf(s.charAt(0));return integer(n<128?n:i<0?63:i+128);});
        unary('chr',function(v){var n=int32(v);if(n<0||n>255)fail(5);return str(n<128?String.fromCharCode(n):ansi.charAt(n-128));});
        stringfn('strcomp',2,3,function(a){var fold=compareMode(a[2]),x=text(a[0]),y=text(a[1]);if(fold){x=x.toLowerCase();y=y.toLowerCase();}return integer(x<y?-1:x>y?1:0);});
        fn('instr',2,4,function(a){var start=a.length>2?int32(a[0]):1,fold=compareMode(a[3]),left=a[a.length>2?1:0],right=a[a.length>2?2:1];if(start<1)fail(5);if(left.k==='null'||right.k==='null')return NULL;var x=text(left),y=text(right);if(fold){x=x.toLowerCase();y=y.toLowerCase();}return num(start>x.length?0:x.indexOf(y,start-1)+1,3);});
        fn('instrrev',2,4,function(a){var start=a[2]?int32(a[2]):-1,fold=compareMode(a[3]);if(start===0||start< -1)fail(5);if(a[0].k==='null'||a[1].k==='null')return NULL;var x=text(a[0]),y=text(a[1]);if(start===-1)start=x.length;if(fold){x=x.toLowerCase();y=y.toLowerCase();}return num(start>x.length||!x?0:!y?start:x.lastIndexOf(y,start-y.length)+1,3);});
        fn('replace',3,6,function(a){var s=text(a[0]),find=text(a[1]),replacement=text(a[2]),start=a[3]?int32(a[3]):1,count=a[4]?int32(a[4]):-1,fold=compareMode(a[5]),out='',at=0,p;
            if(start<1||count< -1)fail(5);s=s.slice(start-1);if(!find||count===0)return str(s);var scan=fold?s.toLowerCase():s,needle=fold?find.toLowerCase():find;
            while(count!==0&&(p=scan.indexOf(needle,at))>=0){out+=s.slice(at,p)+replacement;at=p+find.length;count--;}
            return str(out+s.slice(at));});
        fn('array',0,10000,function(a){return V('array',{items:a.slice(),bounds:[a.length-1],dynamic:false});});
        fn('split',1,4,function(a){var s=text(a[0]),sep=a[1]?text(a[1]):' ',limit=a[2]?int32(a[2]):-1,fold=compareMode(a[3]),parts=[],at=0,p;if(limit< -1)fail(5);
            if(s&&limit!==0){if(!sep)parts=[str(s)];else{var scan=fold?s.toLowerCase():s,needle=fold?sep.toLowerCase():sep;while(limit!==1&&(p=scan.indexOf(needle,at))>=0){parts.push(str(s.slice(at,p)));at=p+sep.length;limit--;}parts.push(str(s.slice(at)));}}
            return V('array',{items:parts,bounds:[parts.length-1],dynamic:false});});
        fn('join',1,2,function(a){if(a[0].k!=='array'||a[0].v.bounds.length!==1)fail(13);return str(a[0].v.items.map(function(v){if(v.k==='null')fail(13);return text(v);}).join(a[1]?text(a[1]):' '));});
        ['lbound','ubound'].forEach(function(n){fn(n,1,2,function(a){var d=a[1]?int32(a[1]):1;if(a[0].k!=='array')fail(13);if(d<1||d>a[0].v.bounds.length)fail(9);return num(n==='lbound'?0:a[0].v.bounds[d-1],3);});});
        fn('filter',2,4,function(a){if(a[0].k!=='array')fail(13);var match=text(a[1]),keep=!a[2]||truth(a[2]),fold=a[3]&&truth(a[3]);if(fold)match=match.toLowerCase();var result=a[0].v.items.filter(function(v){var s=text(v);return ((fold?s.toLowerCase():s).indexOf(match)>=0)===keep;});return V('array',{items:result,bounds:[result.length-1],dynamic:false});});
        fn('dateserial',3,3,function(a){var y=int32(a[0]);if(y>=0&&y<=99)y+=y<30?2000:1900;var d=new Date(y,0,1);d.setMonth(int32(a[1])-1);d.setDate(int32(a[2]));if(d.getFullYear()<100||d.getFullYear()>9999)fail(5);return V('date',d);});
        fn('timeserial',3,3,function(a){var d=new Date(1899,11,30);d.setSeconds(int32(a[0])*3600+int32(a[1])*60+int32(a[2]));return V('date',d);});
        ['year','month','day','hour','minute','second'].forEach(function(n){unary(n,function(v){if(v.k==='null')return NULL;var d=date(v);return integer(n==='year'?d.getFullYear():n==='month'?d.getMonth()+1:n==='day'?d.getDate():n==='hour'?d.getHours():n==='minute'?d.getMinutes():d.getSeconds());});});
        fn('weekday',1,2,function(a){if(a[0].k==='null')return NULL;return integer((date(a[0]).getDay()+8-firstDay(a[1]))%7+1);});
        fn('monthname',1,2,function(a){var n=int32(a[0]);if(n<1||n>12)fail(5);return str((abbreviated(a[1])?monthShort:months)[n-1]);});
        fn('weekdayname',1,3,function(a){var n=int32(a[0]),first=firstDay(a[2]);if(n<1||n>7)fail(5);return str((abbreviated(a[1])?weekdayShort:weekdays)[(n+first-2)%7]);});
        ['datevalue','timevalue'].forEach(function(name){unary(name,function(v){var d=date(str(text(v)));return name==='datevalue'?V('date',new Date(d.getFullYear(),d.getMonth(),d.getDate())):V('date',new Date(1899,11,30,d.getHours(),d.getMinutes(),d.getSeconds()));});});
        fn('formatdatetime',1,2,function(a){
            if(a[0].k==='null')fail(13);var d=date(a[0]),mode=a[1]===undefined?0:int32(a[1]);
            if(mode<0||mode>4||d.getFullYear()<1601)fail(5);
            return str(mode===0?dateText(d):mode===1?d.getDate()+' '+monthGenitive[d.getMonth()]+' '+d.getFullYear()+' г.':mode===2?shortDate(d):mode===3?longTime(d):pad(d.getHours())+':'+pad(d.getMinutes()));
        });
        ['number','currency','percent'].forEach(function(kind){fn('format'+kind,1,5,function(a){return formattedNumber(a,kind);});});
        fn('datepart',2,4,function(a){
            if(a[2]!==undefined)int32(a[2]);if(a[3]!==undefined)int32(a[3]);
            if(a[1].k==='null')return NULL;
            var unit=text(a[0]).toLowerCase(),d=date(a[1]),n,y=d.getFullYear(),first,rule,day,start;
            if(unit==='yyyy')n=y;else if(unit==='q')n=Math.floor(d.getMonth()/3)+1;else if(unit==='m')n=d.getMonth()+1;
            else if(unit==='y')n=dayNumber(d)-dayNumber(new Date(y,0,1))+1;else if(unit==='d')n=d.getDate();
            else if(unit==='h')n=d.getHours();else if(unit==='n')n=d.getMinutes();else if(unit==='s')n=d.getSeconds();
            else if(unit==='w')n=(d.getDay()+8-firstDay(a[2]))%7+1;
            else if(unit==='ww'){
                first=firstDay(a[2]);rule=firstWeek(a[3]);day=dayNumber(d);start=weekStart(y,first,rule);
                if(day<start)start=weekStart(y-1,first,rule);
                if(rule===2&&day>=weekStart(y+1,first,rule))n=1;else n=Math.floor((day-start)/7)+1;
            }else fail(5);return integer(n);
        });
        fn('dateadd',3,3,function(a){var unit=text(a[0]).toLowerCase(),n=round(number(a[1])),d=new Date(date(a[2]).getTime()),day=d.getDate();
            if(unit==='yyyy'||unit==='q'||unit==='m'){var months=unit==='yyyy'?12*n:unit==='q'?3*n:n;d.setDate(1);d.setMonth(d.getMonth()+months);var last=new Date(d.getFullYear(),d.getMonth()+1,0).getDate();d.setDate(Math.min(day,last));}
            else if(['d','y','w','ww'].indexOf(unit)>=0)d.setDate(day+n*(unit==='ww'?7:1));
            else if(unit==='h')d.setHours(d.getHours()+n);else if(unit==='n')d.setMinutes(d.getMinutes()+n);else if(unit==='s')d.setSeconds(d.getSeconds()+n);else fail(5);
            return V('date',d);});
        fn('datediff',3,5,function(a){
            if(a[3]!==undefined)int32(a[3]);if(a[4]!==undefined)int32(a[4]);
            if(a[1].k==='null'||a[2].k==='null')return NULL;var unit=text(a[0]).toLowerCase(),x=date(a[1]),y=date(a[2]),diff=dayNumber(y)-dayNumber(x),n,first;
            function bucket(d,seconds){return trunc((dayNumber(d)*86400+d.getHours()*3600+d.getMinutes()*60+d.getSeconds())/seconds);}
            if(unit==='yyyy')n=y.getFullYear()-x.getFullYear();else if(unit==='m')n=(y.getFullYear()-x.getFullYear())*12+y.getMonth()-x.getMonth();
            else if(unit==='q')n=(y.getFullYear()-x.getFullYear())*4+Math.floor(y.getMonth()/3)-Math.floor(x.getMonth()/3);
            else if(['d','y'].indexOf(unit)>=0)n=diff;
            else if(unit==='h')n=bucket(y,3600)-bucket(x,3600);
            else if(unit==='n')n=bucket(y,60)-bucket(x,60);
            else if(unit==='s')n=bucket(y,1)-bucket(x,1);
            else if(unit==='w')n=trunc(diff/7);
            else if(unit==='ww'){first=firstDay(a[3]);n=((dayNumber(y)-(y.getDay()+8-first)%7)-(dayNumber(x)-(x.getDay()+8-first)%7))/7;}
            else fail(5);
            return num(n,3);});
        fn('now',0,0,function(){return V('date',new Date());});fn('date',0,0,function(){var d=new Date();return V('date',new Date(d.getFullYear(),d.getMonth(),d.getDate()));});
        fn('time',0,0,function(){var d=new Date();return V('date',new Date(1899,11,30,d.getHours(),d.getMinutes(),d.getSeconds()));});
        fn('timer',0,0,function(){var d=new Date();return num(d.getHours()*3600+d.getMinutes()*60+d.getSeconds()+d.getMilliseconds()/1000,4);});
        fn('eval',1,1,function(a,f){return program.dynamic(a[0],f,false,true);});
        fn('execute',1,1,function(a,f){return program.dynamic(a[0],f,false,false);});
        fn('executeglobal',1,1,function(a,f){return program.dynamic(a[0],f,true,false);});
        return b;
    }
    return {create:function(source){
        var p=new Program(__codexVBParser(source));
        return {
            has:function(name){return has.call(p.functions,name.toLowerCase());},
            call:function(name,values){
                var proc=p.functions[name.toLowerCase()],mark=p.temps.length;if(!proc)fail(438);
                try{return raw(p.invoke(proc,values.map(wrap),p.global,null,true));}
                catch(e){if(!e.vb)p.aborting=true;throw e;}
                finally{p.clearTemps(mark);}
            },
            close:function(){p.clearTemps(0);p.global.close();}
        };
    }};
}());
