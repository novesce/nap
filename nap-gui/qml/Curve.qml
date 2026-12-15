import QtQuick

// Static L/R average of the preset EQ. Only repaint on a resize or data change.
Canvas {
    id: graph
    property var samples: []
    readonly property string typeface: Desk.mono
    onSamplesChanged: requestPaint()
    onTypefaceChanged: requestPaint()
    onWidthChanged: requestPaint()
    onHeightChanged: requestPaint()
    onPaint: {
        const ctx = getContext("2d")
        ctx.reset()
        const left = 42, right = width - 24, top = 14, bottom = height - 27
        const w = right-left, h = bottom-top
        if (w < 1 || h < 1) return
        const ticks = [[20,"20"],[50,"50"],[100,"100"],[200,"200"],[500,"500"],[1000,"1k"],[2000,"2k"],[5000,"5k"],[10000,"10k"],[20000,"20k"]]
        const max = Math.max(6,...samples)
        const min = Math.min(-6,...samples)
        const step = Math.max(3,Math.ceil((max-min)/12)*3)
        const zero = Math.max(1,Math.ceil(max/step))
        const intervals = zero + Math.max(1,Math.ceil(-min/step))
        function y(db) { return top + h * (zero-db/step) / intervals }
        ctx.font = '12px "' + graph.typeface + '"'
        ctx.fillStyle = "white"
        ctx.textAlign = "right"
        for(let i=0; i<=intervals; i++) {
            const db = (zero-i)*step
            const ypos = Math.round(y(db))
            if (db === 0 || h / intervals >= 14 || i === 0 || i === intervals)
                ctx.fillText((db > 0 ? "+" : "") + db, left-9, ypos+4)
            ctx.fillStyle = db === 0 ? "rgba(255,255,255,0.64)" : "rgba(255,255,255,0.27)"
            ctx.fillRect(left,ypos,w,1)
            ctx.fillStyle = "white"
        }
        ctx.textAlign = "center"
        for (let [frequency, label] of ticks) {
            const x = Math.round(left + Math.log(frequency / 20) / Math.log(1000)*w)
            ctx.fillStyle = "white"
            ctx.fillText(label,x,height-8)
            ctx.fillStyle = "rgba(255,255,255,0.2)"
            ctx.fillRect(x,top,1,h)
        }
        if(samples.length < 2) return
        ctx.beginPath()
        for(let i=0;i<samples.length;i++) {
            const x = left + w*i/(samples.length-1)
            if(i===0) ctx.moveTo(x,y(samples[i]))
            else ctx.lineTo(x,y(samples[i]))
        }
        ctx.strokeStyle = "white"
        ctx.lineWidth = 2.5
        ctx.stroke()
        ctx.lineTo(right,bottom)
        ctx.lineTo(left,bottom)
        ctx.closePath()
        ctx.clip()
        // A fixed halftone gives the display texture without a render loop.
        ctx.fillStyle = "rgba(255,255,255,0.23)"
        for (let x=left; x<right; x+=4)
            ctx.fillRect(x,top,1.5,h)
    }
}
