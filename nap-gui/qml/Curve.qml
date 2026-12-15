import QtQuick

// Preview the same EQ magnitudes used to initialize the engine's STFT table.
Canvas {
    id: graph
    property var samples: []
    onSamplesChanged: requestPaint()
    onWidthChanged: requestPaint()
    onHeightChanged: requestPaint()
    onPaint: {
        const ctx = getContext("2d")
        ctx.reset()
        const left = 38, right = width - 17, top = 12, bottom = height - 24
        const w = right-left, h = bottom-top
        if (w < 1 || h < 1) return
        const ticks = [[20,"20"],[50,"50"],[100,"100"],[200,"200"],[500,"500"],[1000,"1k"],[2000,"2k"],[5000,"5k"],[10000,"10k"],[20000,"20k"]]
        const max = Math.max(6,...samples)
        const min = Math.min(-6,...samples)
        const step = Math.max(3,Math.ceil((max-min)/12)*3)
        const zero = Math.max(1,Math.min(3,Math.ceil(max/step)))
        const intervals = zero + Math.max(1,Math.ceil(-min/step))
        function y(db) {return top + h * (zero-db/step) / intervals}
        ctx.font = "11px sans-serif"
        ctx.fillStyle = "#98a8bd"
        ctx.textAlign = "right"
        for(let i=0; i<=intervals; i++) {
            const db = (zero-i)*step
            const ypos = y(db)
            ctx.fillText((db>0?"+":"")+db,left-10,ypos+4)
            ctx.strokeStyle = db===0 ? "#506172" : "#2a3441"
            ctx.beginPath()
            ctx.moveTo(left,ypos)
            ctx.lineTo(right,ypos)
            ctx.stroke()
        }
        ctx.textAlign = "center"
        ticks.forEach(function(tick){
            const x = left + Math.log(tick[0]/20) / Math.log(1000)*w
            ctx.fillText(tick[1],x,height-4)
            ctx.strokeStyle = "#293440"
            ctx.beginPath()
            ctx.moveTo(x,top)
            ctx.lineTo(x,bottom)
            ctx.stroke()
        })
        if(samples.length < 2) return
        ctx.beginPath()
        for(let i=0;i<samples.length;i++) {
            const x = left + w*i/(samples.length-1)
            if(i===0) ctx.moveTo(x,y(samples[i]))
            else ctx.lineTo(x,y(samples[i]))
        }
        ctx.strokeStyle = "#77e7c8"
        ctx.lineWidth = 2.5
        ctx.stroke()
        ctx.lineTo(right,bottom)
        ctx.lineTo(left,bottom)
        ctx.closePath()
        const fill = ctx.createLinearGradient(0,top,0,bottom)
        fill.addColorStop(0,"#4577e7c8")
        fill.addColorStop(1,"#0077e7c8")
        ctx.fillStyle = fill
        ctx.fill()
    }
}
