/* Narrow ownership boundary between Rust and the statically linked XSLT engine.
 * No default file/network loader, plugin loader or process-global error sink. */
#include <libxml/parser.h>
#include <libxml/tree.h>
#include <libxml/HTMLtree.h>
#include <libxml/xpathInternals.h>
#include <libxslt/xslt.h>
#include <libxslt/xsltInternals.h>
#include <libxslt/xsltutils.h>
#include <libxslt/transform.h>
#include <libxslt/variables.h>
#include <libxslt/security.h>
#include <libxslt/documents.h>
#include <libxslt/extensions.h>
#include <libxslt/extra.h>
#include <libexslt/exslt.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef int (*cx_cancel_fn)(void *);
typedef char *(*cx_load_fn)(void *, const char *, int);
typedef void (*cx_free_fn)(char *);
typedef struct {
    void *user;
    cx_cancel_fn cancelled;
    cx_load_fn load;
    cx_free_fn free_text;
    int allow_scripts;
    char error[8192];
} cx_run;
#ifdef _MSC_VER
static __declspec(thread) cx_run *active;
#else
static _Thread_local cx_run *active;
#endif
static void capture(void *user, const char *format, ...) {
    cx_run *r = user ? (cx_run *)user : active;
    va_list args;
    size_t n;
    if (!r) return;
    n = strlen(r->error);
    if (n + 1 >= sizeof(r->error)) return;
    va_start(args, format);
    vsnprintf(r->error + n, sizeof(r->error) - n, format, args);
    va_end(args);
    r->error[sizeof(r->error)-1] = 0;
}
static void xml_error(void *user, const xmlError *error) {
    if (error && error->message) capture(user, "%s", error->message);
}
static xmlParserErrors resource_denied(void *user, const char *url,
        const char *id, xmlResourceType type, xmlParserInputFlags flags,
        xmlParserInputPtr *out) {
    (void)user; (void)url; (void)id; (void)type; (void)flags;
    *out = NULL; return XML_IO_LOAD_ERROR;
}
static xmlDocPtr parse(const char *text, const char *base) {
    xmlParserCtxtPtr ctxt = xmlNewParserCtxt();
    xmlDocPtr doc;
    size_t n = strlen(text);
    if (!ctxt || n > 128*1024*1024) { xmlFreeParserCtxt(ctxt); return NULL; }
    xmlCtxtSetErrorHandler(ctxt, xml_error, active);
    xmlCtxtSetResourceLoader(ctxt, resource_denied, NULL);
    doc = xmlCtxtReadMemory(ctxt, text, (int)n, base && *base ? base : NULL,
                            "UTF-8", XML_PARSE_NONET);
    xmlFreeParserCtxt(ctxt);
    if (doc && (doc->intSubset || doc->extSubset)) {
        capture(NULL, "DTD is not allowed in XSLT inputs");
        xmlFreeDoc(doc); return NULL;
    }
    return doc;
}
static xmlDocPtr loader(const xmlChar *uri, xmlDictPtr dict, int options,
                       void *ctxt, xsltLoadType type) {
    char *text;
    xmlDocPtr doc;
    (void)dict; (void)options; (void)ctxt;
    if (!active || !active->load || active->cancelled(active->user)) return NULL;
    text = active->load(active->user, (const char *)uri, type);
    if (!text) { capture(NULL,"XSLT resource is unavailable: %s",uri); return NULL; }
    doc = parse(text, (const char *)uri);
    active->free_text(text);
    return doc;
}
static int allow_read(xsltSecurityPrefsPtr p, xsltTransformContextPtr c, const char *v) {
    (void)p; (void)c; (void)v; return 1; /* actual reads go through loader */
}
static void debug_step(xmlNodePtr cur, xmlNodePtr node, xsltTemplatePtr templ,
                       xsltTransformContextPtr ctxt) {
    (void)cur; (void)node; (void)templ;
    if (active && active->cancelled(active->user)) {
        ctxt->state = XSLT_STATE_STOPPED;
        capture(NULL,"XSLT request cancelled");
    }
}
static int add_call(xsltTemplatePtr templ, xmlNodePtr node) { (void)templ; (void)node; return 0; }
static void drop_call(void) {}
#include "script.c"
#include "schema.c"
void cx_initialize(void) {
    struct { xsltHandleDebuggerCallback handler; xsltAddCallCallback add; xsltDropCallCallback drop; }
        callbacks = {debug_step,add_call,drop_call};
    xmlInitParser(); xsltInit(); exsltRegisterAll();
    xsltSetLoaderFunc(loader);
    xsltSetGenericErrorFunc(NULL,capture);
    xsltSetDebuggerCallbacks(3,&callbacks);
    xsltRegisterExtModuleFunction(BAD_CAST "node-set",BAD_CAST "urn:schemas-microsoft-com:xslt",xsltFunctionNodeSet);
}
void *cx_compile(const char *text, const char *base, cx_run *run) {
    cx_run *old = active;
    xmlDocPtr doc;
    xsltStylesheetPtr style = NULL;
    cx_style *compiled = NULL;
    active=run; run->error[0]=0;
    doc=parse(text,base);
    if(doc) style=xsltParseStylesheetDoc(doc);
    if(!style && doc) xmlFreeDoc(doc);
    if(style) {
        /* Strings returned to KS are Unicode, independent of file encoding. */
        xmlFree(style->encoding); style->encoding=xmlStrdup(BAD_CAST "UTF-8");
        /* MSXML's BSTR transform methods do not add indentation whitespace. */
        style->indent=0;
        compiled=calloc(1,sizeof(*compiled));
        if(compiled) {
            compiled->style=style;
            if(!cx_script_collect(compiled,style,run->allow_scripts)) {
                cx_script_free(compiled);compiled=NULL;
            }
        } else xsltFreeStylesheet(style);
    }
    active=old;
    return compiled;
}
void cx_free_style(void *style) { if(style) cx_script_free(style); }
void cx_free_result(void *result) { xmlFree(result); }
#include "dtd.c"

/* MSXML inserts a Unicode META marker without rewriting authored META nodes.
 * Work on result nodes, not string replacement (which would corrupt scripts). */
static int save_html(xmlDocPtr doc, xmlChar **output, int *length) {
    xmlNodePtr root=xmlDocGetRootElement(doc),head,meta,nl;
    xmlBufferPtr buffer;
    xmlOutputBufferPtr out;
    if(root && !root->ns && !xmlStrcasecmp(root->name,BAD_CAST "html")) {
        for(head=root->children;head;head=head->next) {
            if(head->type!=XML_ELEMENT_NODE || head->ns || xmlStrcasecmp(head->name,BAD_CAST "head"))continue;
            meta=xmlNewNode(NULL,BAD_CAST "META");
            if(!meta)return -1;
            xmlNewProp(meta,BAD_CAST "http-equiv",BAD_CAST "Content-Type");
            xmlNewProp(meta,BAD_CAST "content",BAD_CAST "text/html");
            if(head->children)xmlAddPrevSibling(head->children,meta);else xmlAddChild(head,meta);
            nl=xmlNewText(BAD_CAST "\n");if(nl)xmlAddPrevSibling(meta,nl);
            nl=xmlNewText(BAD_CAST "\n");if(nl)xmlAddNextSibling(meta,nl);
            break;
        }
    }
    buffer=xmlBufferCreate();if(!buffer)return -1;
    out=xmlOutputBufferCreateBuffer(buffer,NULL);if(!out){xmlBufferFree(buffer);return -1;}
    htmlDocContentDumpFormatOutput(out,doc,NULL,0);
    if(xmlOutputBufferClose(out)<0){xmlBufferFree(buffer);return -1;}
    *length=xmlBufferLength(buffer);
    *output=xmlStrndup(xmlBufferContent(buffer),*length);
    xmlBufferFree(buffer);
    return *output ? 0 : -1;
}
typedef struct { int document; const char *path; } cx_node;
typedef struct { const char *xml; const char *base; int owner; int empty; } cx_doc;
typedef struct { const char *name; const char *uri; const char *value; int string_value; const cx_node *nodes; int node_count; } cx_param;
int cx_transform(void *compiled, const char *input, const char *base, const char *node_path,
        const cx_param *params, int count, const cx_doc *documents, int document_count, const char *mode, const char *mode_uri,
        cx_run *run, unsigned char **output, int *length, int *method) {
    cx_run *old=active;
    cx_style *bundle=compiled;
    xsltStylesheetPtr style=bundle->style;
    cx_script_session *scripts=NULL;
    xmlDocPtr doc=NULL,result=NULL;
    xsltTransformContextPtr ctxt=NULL;
    xsltSecurityPrefsPtr security=NULL;
    xmlDocPtr *docs=NULL;
    xmlNodePtr *roots=NULL;
    int ok=0,i,j;
    active=run;run->error[0]=0;*output=NULL;*length=0;*method=0;
    doc=parse(input,base);if(!doc) goto done;
    if(document_count<1)goto done;
    docs=calloc(document_count,sizeof(*docs));roots=calloc(document_count,sizeof(*roots));
    if(!docs||!roots)goto done;
    docs[0]=doc;roots[0]=(xmlNodePtr)doc;
    for(i=1;i<document_count;i++) {
        const cx_doc *d=&documents[i];
        xmlDocPtr parsed=parse(d->empty ? "<codex-empty/>" : d->xml,d->base);
        if(!parsed)goto done;
        if(d->owner>=0) {
            xmlNodePtr wrapper=xmlDocGetRootElement(parsed);
            if(d->owner>=i || !wrapper || !wrapper->children){xmlFreeDoc(parsed);goto done;}
            docs[i]=docs[d->owner];
            roots[i]=xmlDocCopyNode(wrapper->children,docs[i],1);
            xmlFreeDoc(parsed);
            if(!roots[i])goto done;
        }else{
            docs[i]=parsed;roots[i]=(xmlNodePtr)parsed;
            if(d->empty) {xmlNodePtr root=xmlDocGetRootElement(parsed);xmlUnlinkNode(root);xmlFreeNode(root);}
        }
    }
    ctxt=xsltNewTransformContext(style,doc);if(!ctxt) goto done;
    xsltSetTransformErrorFunc(ctxt,run,capture);
    scripts=cx_script_start(bundle,ctxt);
    if(bundle->scripts && !scripts)goto done;
    ctxt->debugStatus=XSLT_DEBUG_RUN;
    if(node_path && *node_path) {
        xmlXPathObjectPtr selected=xmlXPathEvalExpression(BAD_CAST node_path,ctxt->xpathCtxt);
        if(!selected || !selected->nodesetval || selected->nodesetval->nodeNr!=1) {if(selected)xmlXPathFreeObject(selected);goto done;}
        ctxt->initialContextNode=selected->nodesetval->nodeTab[0];
        xmlXPathFreeObject(selected);
    }
    if(mode && *mode) {ctxt->mode=xmlDictLookup(ctxt->dict,BAD_CAST mode,-1);if(mode_uri && *mode_uri)ctxt->modeURI=xmlDictLookup(ctxt->dict,BAD_CAST mode_uri,-1);}
    security=xsltNewSecurityPrefs();if(!security)goto done;
    xsltSetSecurityPrefs(security,XSLT_SECPREF_READ_FILE,allow_read);
    xsltSetSecurityPrefs(security,XSLT_SECPREF_READ_NETWORK,allow_read);
    xsltSetSecurityPrefs(security,XSLT_SECPREF_WRITE_FILE,xsltSecurityForbid);
    xsltSetSecurityPrefs(security,XSLT_SECPREF_WRITE_NETWORK,xsltSecurityForbid);
    xsltSetSecurityPrefs(security,XSLT_SECPREF_CREATE_DIRECTORY,xsltSecurityForbid);
    xsltSetCtxtSecurityPrefs(security,ctxt);
    for(i=0;i<count;i++) {
        const char *name=params[i].name;
        char qualified[1024];
        if(params[i].uri && *params[i].uri) {
            xmlNodePtr root=xmlDocGetRootElement(style->doc);
            xmlNsPtr ns=xmlSearchNsByHref(style->doc,root,BAD_CAST params[i].uri);
            if(!ns || !ns->prefix) {snprintf(qualified,sizeof(qualified),"codex_p%d",i);ns=xmlNewNs(root,BAD_CAST params[i].uri,BAD_CAST qualified);}
            if(!ns || snprintf(qualified,sizeof(qualified),"%s:%s",ns->prefix,name)>=(int)sizeof(qualified))goto done;
            name=qualified;
        }
        if((params[i].string_value ? xsltQuoteOneUserParam(ctxt,BAD_CAST name,BAD_CAST params[i].value)
              :xsltEvalOneUserParam(ctxt,BAD_CAST name,BAD_CAST params[i].value))!=0)goto done;
        if(params[i].string_value==2) {
            xsltStackElemPtr variable=xmlHashLookup2(ctxt->globalVars,BAD_CAST params[i].name,
                params[i].uri && *params[i].uri ? BAD_CAST params[i].uri : NULL);
            xmlXPathObjectPtr value=xmlXPathNewNodeSet(NULL);
            if(!variable || !value){xmlXPathFreeObject(value);goto done;}
            xmlXPathFreeObject(variable->value);variable->value=value;
            for(j=0;j<params[i].node_count;j++) {
                const cx_node *n=&params[i].nodes[j];
                xmlXPathContextPtr xpath;
                xmlXPathObjectPtr selected;
                if(n->document<0 || n->document>=document_count)goto done;
                xpath=xmlXPathNewContext(docs[n->document]);if(!xpath)goto done;
                xpath->node=roots[n->document];
                selected=xmlXPathEvalExpression(BAD_CAST n->path,xpath);
                xmlXPathFreeContext(xpath);
                if(!selected || !selected->nodesetval || selected->nodesetval->nodeNr!=1) {xmlXPathFreeObject(selected);goto done;}
                if(xmlXPathNodeSetAdd(value->nodesetval,selected->nodesetval->nodeTab[0])<0){xmlXPathFreeObject(selected);goto done;}
                xmlXPathFreeObject(selected);
            }
        }
    }
    result=xsltApplyStylesheetUser(style,doc,NULL,NULL,NULL,ctxt);
    if(!result || ctxt->state!=XSLT_STATE_OK || run->cancelled(run->user))goto done;
    *method=style->method && xmlStrEqual(style->method,BAD_CAST "text") ? 2 :
            (result->type==XML_HTML_DOCUMENT_NODE ? 1 : 0);
    if((*method==1 ? save_html(result,output,length) : xsltSaveResultToString(output,length,result,style))<0)goto done;
    ok=1;
done:
    cx_script_end(scripts);
    if(ok && run->cancelled(run->user)){
        xmlFree(*output);*output=NULL;*length=0;ok=0;
        capture(NULL,"XSLT request cancelled during script cleanup");
    }
    if(result)xmlFreeDoc(result);
    if(ctxt)xsltFreeTransformContext(ctxt);
    if(security)xsltFreeSecurityPrefs(security);
    if(docs && roots) {
        /* Detached copies must be freed before their owner documents. */
        for(i=document_count-1;i>0;i--)if(documents[i].owner>=0 && roots[i])xmlFreeNode(roots[i]);
        for(i=document_count-1;i>0;i--)if(documents[i].owner<0 && docs[i])xmlFreeDoc(docs[i]);
    }
    free(roots);free(docs);
    if(doc)xmlFreeDoc(doc);
    active=old;
    return ok;
}
