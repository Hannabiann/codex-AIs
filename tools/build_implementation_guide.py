"""Build Markdown and PDF from docs/guides/codex-AIs-implementation-0.46.html.

Python 3 + reportlab. No database, original KS, server or Office is needed.
Usage: python tools/build_implementation_guide.py [--font-dir DIRECTORY]
The HTML is the editable source; regenerate both outputs after changing it.
"""
from pathlib import Path
from html.parser import HTMLParser
from html import escape
import argparse
import re
import textwrap

ROOT=Path(__file__).resolve().parents[1]
SOURCE=ROOT/'docs/guides/codex-AIs-implementation-0.46.html'
VOID={'meta','br','hr','img','input','link','wbr','source'}

class Node:
    def __init__(self,tag='',attrs=()):
        self.tag=tag;self.attrs=dict(attrs);self.children=[]
    def text(self):
        return ''.join(x if isinstance(x,str) else x.text() for x in self.children)
    def find(self,tag):
        for x in self.children:
            if isinstance(x,Node):
                if x.tag==tag:yield x
                yield from x.find(tag)
    def child(self,tag):
        return next(x for x in self.children if isinstance(x,Node) and x.tag==tag)

class Tree(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True);self.root=Node();self.stack=[self.root]
    def handle_starttag(self,tag,attrs):
        node=Node(tag,attrs);self.stack[-1].children.append(node)
        if tag not in VOID:self.stack.append(node)
    def handle_endtag(self,tag):
        if self.stack[-1].tag!=tag:raise ValueError(f'Unexpected closing {tag}')
        self.stack.pop()
    def handle_data(self,text):self.stack[-1].children.append(text)

def nodes(n):return [x for x in n.children if isinstance(x,Node)]
def normal(s):return re.sub(r'\s+',' ',s).strip()
def plain(n):return normal(n.text())
def slug(s):return re.sub(r'[^\w\- ]','',s.lower()).replace(' ','-')

def source_links(tree):
    section=next(n for n in tree.find('section') if n.attrs.get('id')=='sources')
    return {n.attrs['id']:n.child('b').text() for n in section.find('li')}

def md_inline(n,refs):
    if isinstance(n,str):return n.replace('|','\\|')
    inner=''.join(md_inline(x,refs) for x in n.children)
    if n.tag=='code':return '`'+n.text().replace('`','')+'`'
    if n.tag in ('b','strong'):return '**'+inner+'**'
    if n.tag in ('i','em'):return '*'+inner+'*'
    if n.tag=='br':return '<br>'
    if n.tag=='a':
        if n.attrs.get('class')=='top':return ''
        dest=n.attrs.get('href','')
        if dest.lstrip('#') in refs:
            path,line=refs[dest[1:]].rsplit(':',1)
            dest=f'https://github.com/Hannabiann/codex-AIs/blob/v0.46/{path}#L{line}'
        elif dest and not dest.startswith(('#','http:','https:')):
            dest='guides/'+dest
        return '['+inner+']('+dest+')'
    return inner

def md_blocks(n,refs):
    result=[]
    for x in nodes(n):
        if x.tag=='a':continue
        if x.tag in ('h2','h3'):
            result.append('#'*(2 if x.tag=='h2' else 3)+' '+x.text())
        elif x.tag=='p':result.append(md_inline(x,refs))
        elif x.tag=='figure' and x.attrs.get('class')=='code':
            result.append('*'+x.child('figcaption').text()+'*\n\n```text\n'+x.child('pre').text().strip()+'\n```')
        elif x.tag=='figure' and x.attrs.get('class')=='flow':
            lines=['```mermaid','flowchart TD']
            steps=list(x.find('li'))
            for i,step in enumerate(steps):
                label=(step.child('b').text()+'<br/>'+step.child('span').text()).replace('"',"'")
                lines.append(f'    N{i}["{label}"]')
                if i:lines.append(f'    N{i-1} --> N{i}')
            lines+=['```','',x.child('figcaption').text()]
            result.append('\n'.join(lines))
        elif x.tag=='div' and 'table-wrap' in x.attrs.get('class',''):
            rows=[]
            for row in x.find('tr'):
                rows.append('| '+' | '.join(normal(md_inline(c,refs)) for c in nodes(row))+' |')
            rows.insert(1,'|'+'---|'*len(nodes(next(x.find('tr')))))
            result.append('\n'.join(rows))
        elif x.tag in ('ol','ul'):
            result.append('\n'.join((f'{i}. ' if x.tag=='ol' else '- ')+normal(md_inline(y,refs)) for i,y in enumerate(nodes(x),1)))
        elif x.tag=='aside':result.append('> '+normal(md_inline(x,refs)))
        else:result.append(md_blocks(x,refs))
    return '\n\n'.join(filter(None,result))

def markdown(tree):
    refs=source_links(tree)
    sections=[x for x in tree.find('section') if x.attrs.get('id')!='sources']
    text='# Как работает Codex-AIs 0.46\n\nПуть HTTP-запроса, разбор KS и SQL, тома DB4, параллельная работа и восстановление записи.\n\n'
    text+='[PDF](guides/codex-AIs-implementation-0.46.pdf) · [HTML](guides/codex-AIs-implementation-0.46.html) · [Пример KS](guides/example.ks)\n\n'
    text+='Исходники: 0.46, тег `v0.46`. Проверено 13 декабря 2026 года.\n\n## Содержание\n\n'
    text+='\n'.join('- ['+x.child('h2').text()+'](#'+slug(x.child('h2').text())+')' for x in sections)+'\n\n'
    text+='\n\n'.join(md_blocks(x,refs) for x in sections)
    text+='\n\n---\n\nHTML — редактируемый источник этого руководства. Markdown и PDF обновляются командой `python tools/build_implementation_guide.py` (нужен ReportLab). [Правила доработки](DEVELOPMENT.md) · [Указатель документов](README.md).\n'
    (ROOT/'docs/IMPLEMENTATION_0.46.md').write_text(text,encoding='utf-8',newline='\n')

def pdf(tree,font_dir=None):
    from reportlab.pdfbase import pdfmetrics
    from reportlab.pdfbase.ttfonts import TTFont
    from reportlab.lib import colors
    from reportlab.lib.styles import ParagraphStyle
    from reportlab.lib.enums import TA_LEFT
    from reportlab.lib.pagesizes import A4
    from reportlab.platypus import (BaseDocTemplate,PageTemplate,Frame,Paragraph,Spacer,PageBreak,CondPageBreak,Table,TableStyle,KeepTogether,Preformatted)
    from reportlab.platypus.tableofcontents import TableOfContents
    from reportlab.lib.utils import simpleSplit

    candidates=[font_dir] if font_dir else [Path('C:/Windows/Fonts'),Path('/usr/share/fonts/truetype/dejavu')]
    for d in candidates:
        d=Path(d)
        if (d/'arial.ttf').exists():
            fonts=['arial.ttf','arialbd.ttf','consola.ttf'];break
        if (d/'DejaVuSans.ttf').exists():
            fonts=['DejaVuSans.ttf','DejaVuSans-Bold.ttf','DejaVuSansMono.ttf'];break
    else:raise RuntimeError('Cyrillic TrueType fonts missing; use --font-dir (Arial/Consolas or DejaVu).')
    for name,file in zip(['Body','Body-Bold','Mono'],fonts):pdfmetrics.registerFont(TTFont(name,str(d/file)))
    pdfmetrics.registerFontFamily('Body',normal='Body',bold='Body-Bold',italic='Body',boldItalic='Body-Bold')
    pdfmetrics.registerFontFamily('Mono',normal='Mono',bold='Mono',italic='Mono',boldItalic='Mono')
    ink=colors.HexColor('#1e293b');accent=colors.HexColor('#155e75');line=colors.HexColor('#d3dfe6')
    style=ParagraphStyle('Body',fontName='Body',fontSize=10.2,leading=15,textColor=ink,spaceAfter=8,splitLongWords=True)
    styles={
        'p':style,
        'h1':ParagraphStyle('Title',parent=style,fontName='Body-Bold',fontSize=29,leading=35,textColor=accent,spaceAfter=22),
        'h2':ParagraphStyle('Section',parent=style,fontName='Body-Bold',fontSize=19,leading=24,textColor=accent,spaceAfter=15,keepWithNext=True),
        'h3':ParagraphStyle('Subsection',parent=style,fontName='Body-Bold',fontSize=12,leading=17,spaceBefore=12,spaceAfter=7,keepWithNext=True),
        'small':ParagraphStyle('Small',parent=style,fontSize=8,leading=11,textColor=colors.HexColor('#566779')),
        'cell':ParagraphStyle('Cell',parent=style,fontSize=9,leading=13,spaceAfter=0),
        'flow':ParagraphStyle('Flow',parent=style,fontSize=9,leading=13,spaceAfter=0),
        'code':ParagraphStyle('Code',parent=style,fontName='Mono',fontSize=8,leading=11,spaceAfter=0),
    }
    width=A4[0]-100
    refs=source_links(tree)
    def clean(s):return s.replace('\u2011','-').replace('\u2013','-').replace('\u2014','-')
    def inline(n):
        if isinstance(n,str):return escape(clean(n))
        inner=''.join(inline(x) for x in n.children)
        if n.tag in ('b','strong'):return '<b>'+inner+'</b>'
        if n.tag=='code':return '<font name="Mono" size="8.2">'+inner+'</font>'
        if n.tag in ('em','i'):return inner
        if n.tag=='br':return '<br/>'
        if n.tag=='a':
            href=n.attrs.get('href','')
            if n.attrs.get('class')=='top':return ''
            if href:return '<link href="'+escape(href,quote=True)+'" color="#155e75">'+inner+'</link>'
        return inner
    def para(n,kind='p'):
        return Paragraph(inline(n),styles[kind])

    class GuideDoc(BaseDocTemplate):
        def afterFlowable(self,f):
            if hasattr(f,'bookmark'):
                self.canv.bookmarkPage(f.bookmark)
                self.canv.addOutlineEntry(f.getPlainText(),f.bookmark,0)
                self.notify('TOCEntry',(0,f.getPlainText(),self.page,f.bookmark))
    path=ROOT/'docs/guides/codex-AIs-implementation-0.46.pdf'
    doc=GuideDoc(str(path),pagesize=A4,leftMargin=50,rightMargin=50,topMargin=52,bottomMargin=46,title='Как работает Codex-AIs 0.46',author='codex-AIs contributors',pageCompression=1)
    def page(canvas,doc):
        canvas.saveState();canvas.setStrokeColor(line)
        canvas.line(50,A4[1]-35,A4[0]-50,A4[1]-35)
        canvas.setFont('Body',8);canvas.setFillColor(colors.HexColor('#566779'))
        canvas.drawString(50,A4[1]-27,'Codex-AIs 0.46 | KS, SQL и DB4')
        canvas.drawString(50,26,'Описание реализации | 13 декабря 2026')
        canvas.drawRightString(A4[0]-50,26,str(doc.page));canvas.restoreState()
    doc.addPageTemplates(PageTemplate(id='guide',frames=[Frame(50,46,width,A4[1]-98,id='body',leftPadding=0,rightPadding=0,topPadding=0,bottomPadding=0)],onPage=page))
    story=[Spacer(1,62),Paragraph('Как работает<br/>Codex-AIs 0.46',styles['h1']),Paragraph('Приём запросов, разбор и исполнение KS, SQL по томам DB4, параллельная работа и восстановление записи.',styles['p']),Spacer(1,24),Paragraph('Руководство для разработчика и администратора',styles['h3']),Paragraph('Начните с пути запроса. Для разбора конкретной задачи перейдите к примерам в разделах 20–26. Для первых разделов знание Rust не требуется.',styles['p']),Spacer(1,25),Paragraph('Исходники 0.46<br/>Тег v0.46<br/>13 декабря 2026 года',styles['small']),Spacer(1,20),Paragraph('Учебные имена, запросы и OID вымышлены. В разделах 20–26 приведены примеры для самостоятельной проверки.',styles['small']),PageBreak(),Paragraph('Содержание',styles['h2'])]
    toc=TableOfContents();toc.levelStyles=[ParagraphStyle('TOC',parent=styles['p'],fontSize=10,leading=13,leftIndent=0,rightIndent=20,spaceBefore=1,spaceAfter=1)]
    story.extend([toc,PageBreak()])

    def blocks(n):
        out=[]
        for x in nodes(n):
            if x.tag=='a':continue
            if x.tag=='h2':
                h=para(x,'h2');h.bookmark=n.attrs['id'];out.append(h)
            elif x.tag=='h3':out.append(para(x,'h3'))
            elif x.tag=='p':
                if plain(x)=='Главные структуры в Rust:':continue
                p=para(x,'small' if x.attrs.get('class')=='source' else 'p')
                if plain(x).endswith(':'):p.keepWithNext=True
                if x.attrs.get('class')=='source' and out and isinstance(out[-1],Paragraph):
                    out.append(KeepTogether([out.pop(),p]))
                else:out.append(p)
            elif x.tag=='figure' and x.attrs.get('class')=='code':
                text=clean(x.child('pre').text().strip())
                wrapped=[]
                chars=int((width-24)/pdfmetrics.stringWidth('M','Mono',8))
                for s in text.splitlines():
                    wrapped.extend(textwrap.wrap(s,width=chars,subsequent_indent='    ',replace_whitespace=False,drop_whitespace=False,break_on_hyphens=False) or [''])
                box=Table([[Preformatted('\n'.join(wrapped),styles['code'])]],colWidths=[width])
                box.setStyle(TableStyle([('BACKGROUND',(0,0),(-1,-1),colors.HexColor('#f0f4f7')),('BOX',(0,0),(-1,-1),.5,line),('LEFTPADDING',(0,0),(-1,-1),12),('RIGHTPADDING',(0,0),(-1,-1),12),('TOPPADDING',(0,0),(-1,-1),10),('BOTTOMPADDING',(0,0),(-1,-1),10)]))
                out.append(KeepTogether([para(x.child('figcaption'),'small'),box,Spacer(1,10)]))
            elif x.tag=='figure' and x.attrs.get('class')=='flow':
                steps=list(x.find('li'));rows=[]
                for i in range(0,len(steps),2):
                    row=[]
                    for j in range(i,min(i+2,len(steps))):
                        step=steps[j]
                        text=f'<b>{j+1}. {escape(clean(step.child("b").text()))}</b><br/>'+escape(clean(step.child('span').text()))
                        row.append(Paragraph(text,styles['flow']))
                    rows.append(row+['']*(2-len(row)))
                box=Table(rows,colWidths=[width/2]*2,hAlign='LEFT')
                box.setStyle(TableStyle([('BACKGROUND',(0,0),(-1,-1),colors.HexColor('#edf6f7')),('GRID',(0,0),(-1,-1),.5,colors.HexColor('#b8d4d9')),('VALIGN',(0,0),(-1,-1),'TOP'),('LEFTPADDING',(0,0),(-1,-1),10),('TOPPADDING',(0,0),(-1,-1),10),('BOTTOMPADDING',(0,0),(-1,-1),10)]))
                out.append(KeepTogether([box,Spacer(1,6),para(x.child('figcaption'),'small'),Spacer(1,6)]))
            elif x.tag=='div' and 'table-wrap' in x.attrs.get('class',''):
                rows=[[para(c,'cell') for c in nodes(r)] for r in x.find('tr')]
                count=len(rows[0])
                if not count or any(len(row)!=count for row in rows):
                    raise ValueError('Each row must have the same number of columns')
                ratios={2:(.29,.71),3:(.22,.42,.36),4:(.14,.24,.28,.34)}
                widths=[width*r for r in ratios.get(count,[1/count]*count)]
                table=Table(rows,colWidths=widths,repeatRows=1,hAlign='LEFT')
                table.setStyle(TableStyle([('BACKGROUND',(0,0),(-1,0),colors.HexColor('#e4eff2')),('ROWBACKGROUNDS',(0,1),(-1,-1),[colors.white,colors.HexColor('#f8fafb')]),('GRID',(0,0),(-1,-1),.35,line),('VALIGN',(0,0),(-1,-1),'TOP'),('LEFTPADDING',(0,0),(-1,-1),8),('RIGHTPADDING',(0,0),(-1,-1),8),('TOPPADDING',(0,0),(-1,-1),7),('BOTTOMPADDING',(0,0),(-1,-1),7)]))
                out.extend([table,Spacer(1,12)])
            elif x.tag in ('ol','ul'):
                if 'source-list' in x.attrs.get('class',''):
                    entries=[]
                    for y in nodes(x):
                        key=y.attrs['id'];path,line_no=refs[key].rsplit(':',1)
                        url=f'https://github.com/Hannabiann/codex-AIs/blob/v0.46/{path}#L{line_no}'
                        text='<a name="'+key+'"/><link href="'+url+'" color="#155e75">'+escape(refs[key])+'</link>'
                        marker=y.child('code').text()
                        if marker.strip() not in ('use','impl','pub','pub struct'):
                            text+='<br/><font name="Mono" size="7">'+escape(marker)+'</font>'
                        entries.append(Paragraph(text,styles['small']))
                    rows=[entries[i:i+2]+([''] if i+1==len(entries) else []) for i in range(0,len(entries),2)]
                    box=Table(rows,colWidths=[width/2]*2,hAlign='LEFT')
                    box.setStyle(TableStyle([('VALIGN',(0,0),(-1,-1),'TOP'),('LINEBELOW',(0,0),(-1,-1),.3,line),('LEFTPADDING',(0,0),(-1,-1),4),('RIGHTPADDING',(0,0),(-1,-1),8),('TOPPADDING',(0,0),(-1,-1),5),('BOTTOMPADDING',(0,0),(-1,-1),5)]))
                    out.append(box)
                    continue
                for i,y in enumerate(nodes(x),1):
                    anchor='<a name="'+y.attrs['id']+'"/>' if 'id' in y.attrs else ''
                    prefix=f'{i}. ' if x.tag=='ol' else '- '
                    kind='small' if 'source-list' in x.attrs.get('class','') else 'p'
                    text=anchor+prefix+inline(y)
                    if y.attrs.get('id') in refs:
                        path,line_no=refs[y.attrs['id']].rsplit(':',1)
                        url=f'https://github.com/Hannabiann/codex-AIs/blob/v0.46/{path}#L{line_no}'
                        text+='<br/><link href="'+url+'" color="#155e75">Открыть исходник на GitHub</link>'
                    out.append(Paragraph(text,styles[kind]))
            else:out.extend(blocks(x))
        return out
    sections=list(tree.find('section'))
    for i,s in enumerate(sections):
        if i:story.extend([Spacer(1,18),CondPageBreak(290)])
        story.extend(blocks(s))
    doc.multiBuild(story)
    print(path)

def main():
    ap=argparse.ArgumentParser(description=__doc__);ap.add_argument('--font-dir',type=Path);ap.add_argument('--markdown-only',action='store_true');args=ap.parse_args()
    tree=Tree();tree.feed(SOURCE.read_text('utf-8'));assert len(tree.stack)==1
    markdown(tree.root)
    if not args.markdown_only:pdf(tree.root,args.font_dir)
if __name__=='__main__':main()
