// Own KS programs compiled and executed by kodweb 5.3.2.120 on 2026-11-29.
// No vendor scripts or court data. See docs/KS_COMPATIBILITY_0.34.md.
const COMPATIBILITY_CASES: &[(&str, &str, &str, &[u8])] = &[
    ("bool_output", r###"Output().PrintS(true,"|",false,"|",!0,"|",1<2);"###, "True|False|True|True", include_bytes!("testdata/ks53/compat_bool_output.ksbc")),
    ("bool_print", r###"Output().Print(true,"|",false);"###, "True|False", include_bytes!("testdata/ks53/compat_bool_print.ksbc")),
    ("bool_concat", r###"Output().PrintS(""+true,"|",true+"","|",true+false);"###, "True|True|TrueFalse", include_bytes!("testdata/ks53/compat_bool_concat.ksbc")),
    ("bool_string", r###"Output().PrintS(new String(true),"|",new String(false));"###, "True|False", include_bytes!("testdata/ks53/compat_bool_string.ksbc")),
    ("bool_tostring", r###"Output().PrintS(true.toString(),"|",false.toString());"###, "True|False", include_bytes!("testdata/ks53/compat_bool_tostring.ksbc")),
    ("bool_array", r###"var a=new Array();a[0]=true;a[1]=false;Output().PrintS(a.join("|"));"###, "True|False", include_bytes!("testdata/ks53/compat_bool_array.ksbc")),
    ("bool_template", r###"var a=true;var b=false;{/A=%a B=%b/}"###, "A=%a B=%b", include_bytes!("testdata/ks53/compat_bool_template.ksbc")),
    ("scope_global", r###"var x=9;function f(x){function g(y){return x+y;}return g(3);}Output().PrintS(f(4));"###, "12", include_bytes!("testdata/ks53/compat_scope_global.ksbc")),
    ("scope_visible", r###"function f(){function g(){return 7;}}Output().PrintS(typeof g,"|");f();Output().PrintS(typeof g,"|",g());"###, "Function|Function|7", include_bytes!("testdata/ks53/compat_scope_visible.ksbc")),
    ("scope_conditional", r###"if(false){function g(){return 7;}}Output().PrintS(typeof g,"|",g());"###, "Function|7", include_bytes!("testdata/ks53/compat_scope_conditional.ksbc")),
    ("scope_mutation", r###"var x=9;function f(){var x=4;function g(){x=7;}g();return x;}Output().PrintS(f(),"|",x);"###, "4|7", include_bytes!("testdata/ks53/compat_scope_mutation.ksbc")),
    ("scope_anonymous", r###"var x=9;function f(x){var g=function(y){return x+y;};return g(3);}Output().PrintS(f(4));"###, "12", include_bytes!("testdata/ks53/compat_scope_anonymous.ksbc")),
    ("scope_anonymous_escape", r###"var x=9;function f(x){return function(y){return x+y;};}var g=f(4);Output().PrintS(g(3));"###, "12", include_bytes!("testdata/ks53/compat_scope_anonymous_escape.ksbc")),
    ("scope_anonymous_mutate", r###"var x=9;function f(){var x=4;var g=function(){x=7;};g();return x;}Output().PrintS(f(),"|",x);"###, "4|9", include_bytes!("testdata/ks53/compat_scope_anonymous_mutate.ksbc")),
    ("scope_recursive", r###"function f(x){function g(y){return y<2?1:y*g(y-1);}return g(x);}Output().PrintS(f(5));"###, "120", include_bytes!("testdata/ks53/compat_scope_recursive.ksbc")),
    ("finally_return_normal", r###"function f(){try{Output().PrintS("t");}finally{return 3;}}Output().PrintS("before|",f(),"|after");"###, "tbefore|3|after", include_bytes!("testdata/ks53/compat_finally_return_normal.ksbc")),
    ("finally_return_catch", r###"function f(){try{throw "x";}catch(e){return 2;}finally{return 3;}}Output().PrintS("before|",f(),"|after");"###, "before|3|after", include_bytes!("testdata/ks53/compat_finally_return_catch.ksbc")),
    ("finally_return_throw", r###"function f(){try{throw "x";}finally{return 3;}}try{Output().PrintS("before|",f(),"|after");}catch(e){Output().PrintS("caught:",e);}"###, "before|3|after", include_bytes!("testdata/ks53/compat_finally_return_throw.ksbc")),
    ("finally_throw_return", r###"function f(){try{return 2;}finally{throw "x";}}try{Output().PrintS(f());}catch(e){Output().PrintS("caught:",e);}"###, "caught:x", include_bytes!("testdata/ks53/compat_finally_throw_return.ksbc")),
    ("finally_continue", r###"for(var i=0;i<3;i++){try{Output().PrintS(i);}finally{continue;}}Output().PrintS("after");"###, "012after", include_bytes!("testdata/ks53/compat_finally_continue.ksbc")),
    ("object_instance", r###"function C(){}var c=new C();Output().PrintS((c instanceOf C)?1:0,"|",(c instanceOf Object)?1:0);"###, "1|0", include_bytes!("testdata/ks53/compat_object_instance.ksbc")),
    ("bool_compare", r###"Output().PrintS(true==1,"|",false==0,"|",true=="True","|",true===1);"###, "False|False|True|False", include_bytes!("testdata/ks53/compat_bool_compare.ksbc")),
    ("null_compare", r###"Output().PrintS(null==0,"|",null=="","|",null==false,"|",null===0);"###, "False|False|False|False", include_bytes!("testdata/ks53/compat_null_compare.ksbc")),
    ("array_keys", r###"var a=new Array();a[2]=4;a.x=7;for(var k in a)Output().PrintS(k,":",a[k],"|");"###, "0:|1:|2:4|", include_bytes!("testdata/ks53/compat_array_keys.ksbc")),
    ("param_default", r###"function f(a,b){Output().PrintS(typeof a,"|",a,"|",typeof b,"|",b);}f(2);"###, "number|2|undefined|", include_bytes!("testdata/ks53/compat_param_default.ksbc")),
    ("bool_equal_strings", r###"Output().PrintS(true=="True","|",true=="true","|",false=="False","|",false=="false","|","True"==true,"|",true==" True ","|",false=="0");"###, "True|False|True|False|True|False|False", include_bytes!("testdata/ks53/compat_bool_equal_strings.ksbc")),
    ("bool_strict_strings", r###"Output().PrintS(true==="True","|",false==="False","|",true!=false,"|",true>false);"###, "False|False|True|True", include_bytes!("testdata/ks53/compat_bool_strict_strings.ksbc")),
    ("array_holes", r###"var a=new Array();a[2]=4;a[10]=8;a.x=7;for(var k in a)Output().PrintS(k,":",typeof k,"=",a[k],"|");"###, "0:number=|1:number=|2:number=4|3:number=|4:number=|5:number=|6:number=|7:number=|8:number=|9:number=|10:number=8|", include_bytes!("testdata/ks53/compat_array_holes.ksbc")),
    ("array_grow", r###"var a=new Array();a[0]=1;for(var k in a){Output().PrintS(k);if(k==0)a[2]=3;}"###, "012", include_bytes!("testdata/ks53/compat_array_grow.ksbc")),
    ("array_shrink", r###"var a=new Array();a[2]=3;for(var k in a){Output().PrintS(k);if(k==0)a.length=1;}"###, "012", include_bytes!("testdata/ks53/compat_array_shrink.ksbc")),
    ("array_delete", r###"var a=new Array();a[2]=3;delete a[2];for(var k in a)Output().PrintS(k,":",a[k],"|");Output().PrintS("n=",a.length);"###, "0:|1:|n=2", include_bytes!("testdata/ks53/compat_array_delete.ksbc")),
    ("array_empty_props", r###"var a=new Array();a.x=7;for(var k in a)Output().PrintS(k);Output().PrintS("n=",a.length,";x=",a.x);"###, "n=0;x=", include_bytes!("testdata/ks53/compat_array_empty_props.ksbc")),
    ("array_order", r###"var a=new Array();a[10]=1;for(var k in a)Output().PrintS(k,",");"###, "0,1,2,3,4,5,6,7,8,9,10,", include_bytes!("testdata/ks53/compat_array_order.ksbc")),
    ("named_block", r###"var x=9;{function f(){return x;}}Output().PrintS(f());"###, "9", include_bytes!("testdata/ks53/compat_named_block.ksbc")),
    ("named_loop", r###"for(var i=0;i<0;i++){function f(){return 7;}}Output().PrintS(f());"###, "7", include_bytes!("testdata/ks53/compat_named_loop.ksbc")),
    ("named_try", r###"try{throw "x";function f(){return 7;}}catch(e){}Output().PrintS(f());"###, "7", include_bytes!("testdata/ks53/compat_named_try.ksbc")),
    ("named_switch", r###"switch(1){case 2:function f(){return 7;}}Output().PrintS(f());"###, "7", include_bytes!("testdata/ks53/compat_named_switch.ksbc")),
    ("named_in_anon", r###"var a=function(){function f(){return 7;}};Output().PrintS(typeof f,"|",f());"###, "Function|7", include_bytes!("testdata/ks53/compat_named_in_anon.ksbc")),
    ("anon_global_set", r###"var x=9;var f=function(){x=7;return x;};Output().PrintS(f(),"|",x);"###, "7|9", include_bytes!("testdata/ks53/compat_anon_global_set.ksbc")),
    ("anon_local_set", r###"var x=9;var f=function(){var x=7;return x;};Output().PrintS(f(),"|",x);"###, "7|9", include_bytes!("testdata/ks53/compat_anon_local_set.ksbc")),
    ("anon_global_read", r###"var x=9;function f(x){return function(){return x;};}var g=f(4);Output().PrintS(g());"###, "9", include_bytes!("testdata/ks53/compat_anon_global_read.ksbc")),
    ("anon_parameter", r###"var x=9;var f=function(x){return x;};Output().PrintS(f(4),"|",x);"###, "4|9", include_bytes!("testdata/ks53/compat_anon_parameter.ksbc")),
    ("anon_state", r###"var x=9;var f=function(){x=x+1;return x;};Output().PrintS(f(),"|",f(),"|",x);"###, "10|10|9", include_bytes!("testdata/ks53/compat_anon_state.ksbc")),
    ("anon_outer_new", r###"function f(x){var y=5;return function(){return y;};}var g=f(4);Output().PrintS(typeof g(),"|",g());"###, "undefined|", include_bytes!("testdata/ks53/compat_anon_outer_new.ksbc")),
    ("anon_new_assignment", r###"var f=function(){y=7;return y;};Output().PrintS(f(),"|",typeof y,"|",y);"###, "7|undefined|", include_bytes!("testdata/ks53/compat_anon_new_assignment.ksbc")),
    ("named_global_set", r###"var x=9;function f(){x=7;return x;}Output().PrintS(f(),"|",x);"###, "7|7", include_bytes!("testdata/ks53/compat_named_global_set.ksbc")),
    ("anon_implicit", r###"x=9;var f=function(){x=7;return x;};Output().PrintS(f(),"|",x);"###, "7|9", include_bytes!("testdata/ks53/compat_anon_implicit.ksbc")),
    ("anon_method", r###"var x=9;var o=new Object();o.f=function(){x=7;return x;};Output().PrintS(o.f(),"|",x);"###, "7|7", include_bytes!("testdata/ks53/compat_anon_method.ksbc")),
    ("anon_constructor", r###"var x=9;var f=function(){x=7;this.y=x;};var o=new f();Output().PrintS(o.y,"|",x);"###, "7|9", include_bytes!("testdata/ks53/compat_anon_constructor.ksbc")),
    ("anon_annotated_param", r###"var x=9;function g(x){#
return function(){#
return x;
}#
;
}#
var f=g(4);Output().PrintS(f());"###, "9", include_bytes!("testdata/ks53/compat_anon_annotated_param.ksbc")),
    ("anon_one_newline", r###"var x=9;var f=function(){
x=7;return x;
};Output().PrintS(f(),"|",x);"###, "7|9", include_bytes!("testdata/ks53/compat_anon_one_newline.ksbc")),
    ("named_annotated_capture", r###"var x=9;function f(x){#
function g(y){#
return x+y;
}#
return g(3);
}#
Output().PrintS(f(4));"###, "12", include_bytes!("testdata/ks53/compat_named_annotated_capture.ksbc")),
    ("global_var_this", r###"var x=9;Output().PrintS(x,"|",this.x);"###, "9|", include_bytes!("testdata/ks53/compat_global_var_this.ksbc")),
    ("global_implicit_this", r###"x=9;Output().PrintS(x,"|",this.x);"###, "9|", include_bytes!("testdata/ks53/compat_global_implicit_this.ksbc")),
    ("finally_return_override", r###"function f(){try{return 2;}finally{return 3;}}Output().PrintS("before|",f(),"|after");"###, "", include_bytes!("testdata/ks53/compat_finally_return_override.ksbc")),
    ("finally_nested_return", r###"function f(){try{try{return 2;}finally{return 3;}}finally{Output().PrintS("outer");}}Output().PrintS(f(),"|after");"###, "outer", include_bytes!("testdata/ks53/compat_finally_nested_return.ksbc")),
    ("finally_break", r###"for(var i=0;i<3;i++){try{Output().PrintS(i);}finally{break;}}Output().PrintS("after");"###, "012after", include_bytes!("testdata/ks53/compat_finally_break.ksbc")),
    ("string_index", r###"var s="abc";Output().PrintS(s[0],"|",s[1],"|",s.length);"###, "|3|3", include_bytes!("testdata/ks53/compat_string_index.ksbc")),
];
