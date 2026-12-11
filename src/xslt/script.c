/* Included by bridge.c. Per-transform JScript environments: no native I/O
 * bindings and no retained input-node pointers beyond the transformation. */
#include "duktape.h"
typedef struct cx_script { char *uri,*source; int vb; struct cx_script *next; } cx_script;
typedef struct { xsltStylesheetPtr style; cx_script *scripts; } cx_style;
static void cx_vb_initialize(duk_context *,const char *);
static int cx_vb_has(duk_context *,const char *);
static void cx_vb_invoke(duk_context *,const char *,xmlXPathObjectPtr *,int);
static void cx_vb_close(duk_context *);
typedef struct cx_script_session { cx_script *script; duk_context *js; xmlXPathFuncLookupFunc fallback;void *fallback_data;struct cx_script_session *next; } cx_script_session;
int cx_script_cancel(void *udata) {
    (void)udata;return active && active->cancelled(active->user);
}
static char *cx_strdup(const char *s) {
    size_t n=strlen(s)+1;char *p=malloc(n);if(p)memcpy(p,s,n);return p;
}
static void cx_script_end(cx_script_session *s) {
    while(s){cx_script_session *next=s->next;if(s->js){if(s->script->vb)cx_vb_close(s->js);duk_destroy_heap(s->js);}free(s);s=next;}
}
static void cx_script_free(cx_style *c) {
    cx_script *s=c->scripts;
    while(s){cx_script *next=s->next;free(s->uri);free(s->source);free(s);s=next;}
    xsltFreeStylesheet(c->style);free(c);
}
static int cx_script_collect_doc(cx_style *c,xmlDocPtr doc,int allowed) {
    xmlNodePtr root=xmlDocGetRootElement(doc),n;
    for(n=root?root->children:NULL;n;n=n->next) {
        xmlChar *prefix,*lang,*code;xmlNsPtr ns;cx_script *s;char *joined;
        size_t a,b;int vb;
        if(n->type!=XML_ELEMENT_NODE || !n->ns || !xmlStrEqual(n->ns->href,BAD_CAST "urn:schemas-microsoft-com:xslt") || !xmlStrEqual(n->name,BAD_CAST "script"))continue;
        if(!allowed){capture(NULL,"XSLT scripts require AllowXsltScript");return 0;}
        prefix=xmlGetProp(n,BAD_CAST "implements-prefix");lang=xmlGetProp(n,BAD_CAST "language");
        ns=prefix?xmlSearchNs(n->doc,n,prefix):NULL;xmlFree(prefix);
        if(!ns || !ns->href || !*ns->href){xmlFree(lang);capture(NULL,"Script namespace is missing");return 0;}
        vb=lang && !xmlStrcasecmp(lang,BAD_CAST "VBScript");
        if(lang && !vb && xmlStrcasecmp(lang,BAD_CAST "JScript") && xmlStrcasecmp(lang,BAD_CAST "JavaScript")) {
            capture(NULL,"Unsupported XSLT script language: %s",lang);xmlFree(lang);return 0;
        }
        xmlFree(lang);code=xmlNodeGetContent(n);if(!code)return 0;
        for(s=c->scripts;s;s=s->next)if(!strcmp(s->uri,(const char *)ns->href))break;
        if(!s){s=calloc(1,sizeof(*s));if(!s){xmlFree(code);return 0;}s->uri=cx_strdup((const char *)ns->href);s->source=cx_strdup("");s->next=c->scripts;c->scripts=s;if(!s->uri||!s->source){xmlFree(code);return 0;}}
        if(*s->source && s->vb!=vb){xmlFree(code);capture(NULL,"One script namespace cannot mix languages");return 0;}s->vb=vb;
        a=strlen(s->source);b=xmlStrlen(code);joined=realloc(s->source,a+b+2);
        if(!joined){xmlFree(code);return 0;}s->source=joined;joined[a]='\n';memcpy(joined+a+1,code,b+1);xmlFree(code);
    }
    return 1;
}
static int cx_script_collect(cx_style *c,xsltStylesheetPtr style,int allowed) {
    xsltStylesheetPtr child;xsltDocumentPtr doc;
    if(!cx_script_collect_doc(c,style->doc,allowed))return 0;
    for(doc=style->docList;doc;doc=doc->next)if(doc->doc!=style->doc && !cx_script_collect_doc(c,doc->doc,allowed))return 0;
    for(child=style->imports;child;child=child->next)if(!cx_script_collect(c,child,allowed))return 0;
    return 1;
}
static xmlNodePtr cx_js_node(duk_context *d,duk_idx_t index) {
    xmlNodePtr n;duk_get_prop_string(d,index,"\xffnode");n=duk_get_pointer(d,-1);duk_pop(d);return n;
}
static void cx_push_node(duk_context *,xmlNodePtr);
static duk_ret_t cx_node_attr(duk_context *d) {
    const char *name=duk_require_string(d,0);xmlNodePtr n;xmlChar *v;
    duk_push_this(d);n=cx_js_node(d,-1);duk_pop(d);
    if(!n || n->type!=XML_ELEMENT_NODE)return DUK_RET_TYPE_ERROR;
    v=xmlGetProp(n,BAD_CAST name);if(v){duk_push_string(d,(const char *)v);xmlFree(v);}else duk_push_null(d);return 1;
}
static duk_ret_t cx_list_item(duk_context *d) {
    duk_uint_t at;
    if(duk_get_current_magic(d)==1) {
        duk_push_this(d);duk_get_prop_string(d,-1,"\xff" "cursor");at=duk_get_uint_default(d,-1,0);duk_pop(d);
        duk_push_uint(d,at+1);duk_put_prop_string(d,-2,"\xff" "cursor");
    }else{at=duk_require_uint(d,0);duk_push_this(d);}
    duk_get_prop_index(d,-1,at);if(duk_is_undefined(d,-1)){duk_pop(d);duk_push_null(d);}return 1;
}
static duk_ret_t cx_list_reset(duk_context *d) {
    duk_push_this(d);duk_push_uint(d,0);duk_put_prop_string(d,-2,"\xff" "cursor");return 0;
}
static void cx_push_node(duk_context *d,xmlNodePtr n) {
    xmlChar *text;xmlBufferPtr b;
    if(!n){duk_push_null(d);return;}
    duk_push_object(d);duk_push_pointer(d,n);duk_put_prop_string(d,-2,"\xffnode");
    duk_push_string(d,(const char *)n->name);duk_put_prop_string(d,-2,"nodeName");
    duk_push_int(d,n->type);duk_put_prop_string(d,-2,"nodeType");
    text=xmlNodeGetContent(n);duk_push_string(d,text?(const char *)text:"");duk_put_prop_string(d,-2,"text");xmlFree(text);
    b=xmlBufferCreate();if(b){xmlNodeDump(b,n->doc,n,0,0);duk_push_string(d,(const char *)xmlBufferContent(b));xmlBufferFree(b);}else duk_push_string(d,"");
    duk_put_prop_string(d,-2,"xml");duk_push_c_function(d,cx_node_attr,1);duk_put_prop_string(d,-2,"getAttribute");
}
static void cx_push_xpath(duk_context *d,xmlXPathObjectPtr x) {
    int i;
    if(x->type==XPATH_STRING)duk_push_string(d,(const char *)x->stringval);
    else if(x->type==XPATH_NUMBER)duk_push_number(d,x->floatval);
    else if(x->type==XPATH_BOOLEAN)duk_push_boolean(d,x->boolval);
    else if(x->type==XPATH_NODESET || x->type==XPATH_XSLT_TREE) {
        int count=x->nodesetval?x->nodesetval->nodeNr:0;
        duk_push_object(d);duk_push_true(d);duk_put_prop_string(d,-2,"\xffnodes");
        duk_push_int(d,count);duk_put_prop_string(d,-2,"length");
        for(i=0;i<count;i++){cx_push_node(d,x->nodesetval->nodeTab[i]);duk_put_prop_index(d,-2,i);}
        duk_push_c_function(d,cx_list_item,1);duk_put_prop_string(d,-2,"item");
        duk_push_c_function(d,cx_list_item,0);duk_set_magic(d,-1,1);duk_put_prop_string(d,-2,"nextNode");
        duk_push_c_function(d,cx_list_reset,0);duk_put_prop_string(d,-2,"reset");
    }else duk_push_undefined(d);
}
static xmlXPathObjectPtr cx_js_string(duk_context *d) {
    duk_size_t length;const unsigned char *p=(const unsigned char *)duk_get_lstring(d,-1,&length);
    unsigned char *out=malloc(length+1);size_t i=0,j=0;xmlXPathObjectPtr result;
    if(!out)return NULL;
    while(i<length){
        if(i+5<length && p[i]==0xed && (p[i+1]&0xf0)==0xa0 && (p[i+2]&0xc0)==0x80 && p[i+3]==0xed && (p[i+4]&0xf0)==0xb0 && (p[i+5]&0xc0)==0x80){
            unsigned cp=0x10000+((((p[i+1]&15)<<6)|(p[i+2]&63))<<10)+(((p[i+4]&15)<<6)|(p[i+5]&63));
            out[j++]=0xf0|(cp>>18);out[j++]=0x80|((cp>>12)&63);out[j++]=0x80|((cp>>6)&63);out[j++]=0x80|(cp&63);i+=6;
        }else out[j++]=p[i++];
    }
    out[j]=0;result=xmlXPathNewString(out);free(out);return result;
}
static xmlXPathObjectPtr cx_js_result(duk_context *d) {
    xmlXPathObjectPtr x;xmlNodePtr n;int i,count;
    if(duk_is_boolean(d,-1))return xmlXPathNewBoolean(duk_get_boolean(d,-1));
    if(duk_is_number(d,-1))return xmlXPathNewFloat(duk_get_number(d,-1));
    if(duk_is_string(d,-1))return cx_js_string(d);
    if(!duk_is_object(d,-1))return NULL;
    n=cx_js_node(d,-1);if(n)return xmlXPathNewNodeSet(n);
    duk_get_prop_string(d,-1,"\xffnodes");i=duk_get_boolean(d,-1);duk_pop(d);if(!i)return NULL;
    x=xmlXPathNewNodeSet(NULL);if(!x)return NULL;
    duk_get_prop_string(d,-1,"length");count=duk_get_int_default(d,-1,0);duk_pop(d);
    for(i=0;i<count;i++){duk_get_prop_index(d,-1,i);n=cx_js_node(d,-1);duk_pop(d);if(n)xmlXPathNodeSetAdd(x->nodesetval,n);}
    return x;
}
typedef struct { const char *name; xmlXPathObjectPtr *args,result; int count,vb; } cx_js_invocation;
static duk_ret_t cx_js_invoke(duk_context *d,void *user) {
    cx_js_invocation *call=user;int i;
    if(call->vb)cx_vb_invoke(d,call->name,call->args,call->count);
    else {
        duk_get_global_string(d,call->name);
        for(i=0;i<call->count;i++)cx_push_xpath(d,call->args[i]);
        duk_call(d,call->count);
    }
    call->result=cx_js_result(d);
    return 0;
}
static void cx_js_call(xmlXPathParserContextPtr p,int count) {
    xsltTransformContextPtr t=xsltXPathGetTransformContext(p);
    cx_script_session *s=t?t->_private:NULL;xmlXPathObjectPtr *args=NULL,result=NULL;int i;
    for(;s;s=s->next)if(xmlStrEqual(p->context->functionURI,BAD_CAST s->script->uri))break;
    if(!s || count<0 || count>10000)goto fail;
    args=calloc(count?count:1,sizeof(*args));if(!args)goto fail;
    for(i=count-1;i>=0;i--)args[i]=valuePop(p);
    for(i=0;i<count;i++)if(!args[i])goto fail;
    {
        cx_js_invocation call={(const char *)p->context->function,args,NULL,count,s->script->vb};
        duk_set_top(s->js,0);
        if(duk_safe_call(s->js,cx_js_invoke,&call,0,1)!=DUK_EXEC_SUCCESS){capture(NULL,"XSLT script: %s",duk_safe_to_string(s->js,-1));goto fail;}
        result=call.result;
    }
    if(!result){capture(NULL,"XSLT script returned an unsupported value");goto fail;}
    valuePush(p,result);result=NULL;goto done;
fail:
    if(t)t->state=XSLT_STATE_STOPPED;
    xmlXPathSetTypeError(p);
done:
    if(args){for(i=0;i<count;i++)xmlXPathFreeObject(args[i]);free(args);}
    if(s && s->js)duk_set_top(s->js,0);
}
static xmlXPathFunction cx_script_lookup(void *user,const xmlChar *name,const xmlChar *uri) {
    cx_script_session *head=user,*s;
    for(s=head;s;s=s->next)if(uri && xmlStrEqual(uri,BAD_CAST s->script->uri) && s->script->vb && cx_vb_has(s->js,(const char *)name))return cx_js_call;
    return head && head->fallback?head->fallback(head->fallback_data,name,uri):NULL;
}
typedef struct { cx_script *script; xsltTransformContextPtr transform; } cx_js_setup;
static duk_ret_t cx_js_initialize(duk_context *d,void *user) {
    cx_js_setup *setup=user;
    if(setup->script->vb){cx_vb_initialize(d,setup->script->source);return 0;}
    duk_eval_string(d,setup->script->source);
    duk_pop(d);duk_push_global_object(d);duk_enum(d,-1,DUK_ENUM_OWN_PROPERTIES_ONLY);
    while(duk_next(d,-1,1)) {
        if(duk_is_callable(d,-1))xsltRegisterExtFunction(setup->transform,BAD_CAST duk_get_string(d,-2),BAD_CAST setup->script->uri,cx_js_call);
        duk_pop_2(d);
    }
    return 0;
}
static cx_script_session *cx_script_start(cx_style *c,xsltTransformContextPtr t) {
    cx_script *source;cx_script_session *head=NULL;
    for(source=c->scripts;source;source=source->next) {
        cx_script_session *s=calloc(1,sizeof(*s));if(!s)goto fail;
        s->script=source;s->next=head;head=s;
        s->js=duk_create_heap_default();if(!s->js)goto fail;
        {cx_js_setup setup={source,t};
        if(duk_safe_call(s->js,cx_js_initialize,&setup,0,1)!=DUK_EXEC_SUCCESS){capture(NULL,"XSLT script: %s",duk_safe_to_string(s->js,-1));goto fail;}}
        duk_set_top(s->js,0);
    }
    t->_private=head;
    if(head){head->fallback=t->xpathCtxt->funcLookupFunc;head->fallback_data=t->xpathCtxt->funcLookupData;xmlXPathRegisterFuncLookup(t->xpathCtxt,cx_script_lookup,head);}
    return head;
fail:
    cx_script_end(head);return NULL;
}
#include "vbscript.c"
