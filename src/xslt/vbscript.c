/* Portable VBScript runs in the same protected, cancellable engine as
 * JScript. No COM provider, Windows runtime or child process is involved. */
#include "vb_parser.h"
#include "vb_runtime.h"

static void cx_vb_initialize(duk_context *d,const char *source) {
    duk_eval_string(d,cx_vb_parser);duk_pop(d);
    duk_eval_string(d,cx_vb_runtime);duk_pop(d);
    duk_get_global_string(d,"__codexVB");
    duk_get_prop_string(d,-1,"create");duk_push_string(d,source);duk_call(d,1);
    duk_push_heap_stash(d);duk_dup(d,-2);duk_put_prop_string(d,-2,"\xffvb");
    duk_set_top(d,0);
}
static void cx_vb_program(duk_context *d) {
    duk_push_heap_stash(d);duk_get_prop_string(d,-1,"\xffvb");duk_remove(d,-2);
}
static void cx_vb_invoke(duk_context *d,const char *name,xmlXPathObjectPtr *args,int count) {
    int i;
    cx_vb_program(d);duk_get_prop_string(d,-1,"call");duk_dup(d,-2);
    duk_push_string(d,name);duk_push_array(d);
    for(i=0;i<count;i++){cx_push_xpath(d,args[i]);duk_put_prop_index(d,-2,i);}
    duk_call_method(d,2);
}
static duk_ret_t cx_vb_lookup(duk_context *d,void *user) {
    cx_vb_program(d);duk_get_prop_string(d,-1,"has");duk_dup(d,-2);
    duk_push_string(d,(const char *)user);duk_call_method(d,1);return 1;
}
static int cx_vb_has(duk_context *d,const char *name) {
    duk_idx_t top=duk_get_top(d);int exists=0;
    if(duk_safe_call(d,cx_vb_lookup,(void *)name,0,1)==DUK_EXEC_SUCCESS)exists=duk_get_boolean(d,-1);
    else capture(NULL,"VBScript lookup: %s",duk_safe_to_string(d,-1));
    duk_set_top(d,top);return exists;
}
static duk_ret_t cx_vb_cleanup(duk_context *d,void *user) {
    (void)user;cx_vb_program(d);
    if(duk_is_object(d,-1)){duk_get_prop_string(d,-1,"close");duk_dup(d,-2);duk_call_method(d,0);}
    return 0;
}
static void cx_vb_close(duk_context *d) {
    /* Run class termination while XML inputs are still alive. Both script
     * errors and cancellation stay inside a protected Duktape boundary. */
    duk_set_top(d,0);(void)duk_safe_call(d,cx_vb_cleanup,NULL,0,0);duk_set_top(d,0);
}
